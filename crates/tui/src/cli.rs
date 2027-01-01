//! Clap command-line interface for the `opencode-rs` binary.
//!
//! Surface (T2.E1):
//!
//! ```text
//! opencode-rs [tui] [directory] [-c | -s <uuid>] [--fork] [-p <prompt>] [-m <model>] [--agent <name>]
//! opencode-rs run ["<prompt>"] [--stdin] [--context-file <path>]... [--file <path>]...
//!                 [--continue|-c | --session <uuid|ses_NAME>] [--fork] [--worktree[=name]]
//!                 [--ephemeral | --title <text>] [--archived] [--agent <name>] [--model <id>] [--mode <build|plan>] [--yes]
//!                 [--on-denial <fail|continue>] [--json | --format <default|text|transcript|json|opencode>] [--thinking]
//! opencode-rs sessions [--json] [--full] [--archived] [--search <query> [--search-offset <n>]] [--limit <n>]
//! opencode-rs session list [--json] [--full] [--archived] [--search <query> [--search-offset <n>]] [--limit <n>]
//! opencode-rs session new [--title <text>] [--model <id>] [--mode <build|plan>] [--agent <name>] [--json]
//! opencode-rs session lineage <uuid> [--json]
//! opencode-rs session archive <uuid> [--json]
//! opencode-rs session unarchive <uuid> [--json]
//! opencode-rs session delete <uuid> --yes [--json]
//! opencode-rs session export [session | --pick] [-o <file>] [--include-recordings] [--json]
//! opencode-rs session import <file> [--json]
//! opencode-rs worktree list [--json]
//! opencode-rs stats [--days <n> | --year <yyyy> | --all] [--all-projects] [--full] [--json]
//! opencode-rs undo [--session <uuid>] [--json]
//! opencode-rs redo [--session <uuid>] [--json]
//! opencode-rs export [session | --pick] [-o <file>] [--include-recordings] [--json]
//! opencode-rs import <file> [--json]
//! opencode-rs review [session] [--source session|uncommitted|branch|committed] [--base <ref>] [--path <path>] [--ignore-whitespace] [--json]
//! opencode-rs mcp list [--json | --short]
//! opencode-rs mcp auth <server> [--no-browser] [--timeout <seconds>]
//! opencode-rs mcp logout <server> [--require-revocation]
//! opencode-rs auth logout --mcp <server> [--require-revocation]
//! opencode-rs agents list [--json]
//! opencode-rs commands list [--json]
//! opencode-rs doctor [--json]
//! opencode-rs models [--json]
//! opencode-rs models --provider <ID> --available [--json | --ids]
//! opencode-rs models --provider <ID> --add <REMOTE_ID> [--yes] [--json]
//! opencode-rs auth set <provider>
//! opencode-rs auth list [--json]
//! opencode-rs auth remove <provider>
//! ```
//!
//! `run` drives the shared [`crate::runtime::Runtime`] and prints the
//! turn's [`AgentEvent`] stream. With `--json` or `--format json` it emits one
//! compact JSON object per line on stdout. Human-readable output streams the
//! parent answer to stdout. The summary goes to stdout by default or stderr
//! with `--format text`. Tool progress and optional parent
//! reasoning (`--thinking`) normally go to stderr. Transcript mode groups
//! parent progress and the answer on stdout, leaving totals on stderr. Errors are
//! always written to stderr. Tracing logs go to
//! `${XDG_STATE_HOME:-~/.local/state}/opencode-rs/debug.log`, never stdout.
//!
//! A local name such as `ses_review` can create a chat with its first prompt.
//! The name continues to select the same UUID until that chat is deleted.
//!
//! T93 adds terminal continuation and credential management: `run --continue`
//! (most recently updated unarchived top-level session in the current workspace) or
//! `run --session <uuid|ses_NAME>` (a specific top-level session of this workspace)
//! loads the stored history through the same runtime/runner path as a fresh
//! run, appends the new user prompt, runs the turn, and touches the session's
//! `updated_at`; `--agent <name>` selects a loaded custom primary agent for
//! the turn (persisted in the `session_agents` sidecar like the desktop) and
//! `--model`/`--mode` override the session's recorded model/mode. `mcp auth`
//! runs the real T67 authorization-code + PKCE OAuth flow from the terminal
//! (`--no-browser` prints the URL instead of opening the system browser) and
//! By default `mcp logout` tries revocation then deletes the local tokens. `auth
//! list`/`auth remove` inspect and manage stored provider keys without ever
//! printing key material.
//!
//! Exit codes for `run`: `0` success (`Completed` / `MaxSteps`), `1` runtime /
//! provider / config / auth errors or unanswered MCP forms, `2` permission denied,
//! `124` cancelled by the run timeout, `130` cancelled by Ctrl+C,
//! `143` cancelled by SIGTERM on Unix.
//! With `--on-denial continue` a completed reply can exit `0` after a
//! denial. The action remains blocked and the warning goes to stderr.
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

use opencode_core::agent::{AuxiliaryTotals, TaskTextCheck, TurnOutcome, UserAttachment};
use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::mode::AgentMode;
use opencode_core::model::{ModelCatalog, ModelSpec, ProviderSpec};
use opencode_core::normalize_path;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::snapshot::SnapshotError;
use opencode_integrations::config::{
    catalog_for, load_config, ConfigError, ConfigLoader, ConfigPaths, CustomAgentDefinition,
    LoadedConfig, MissingApiKey,
};
use opencode_integrations::mcp::{McpServerOutcome, OAuthError};
use opencode_storage::git_review::GitReviewOptions;
use opencode_storage::repository::{
    RunContinuation as Continuation, RunSelection, SessionRecord, SqliteRepository, StorageError,
};
use opencode_storage::review::{ReviewFileStatus, ReviewSource, SessionReview};
use opencode_storage::snapshots::GitSnapshotManager;

use crate::runtime::{
    self, Runtime, RuntimeError, RuntimeOptions, EXIT_ERROR, EXIT_PERMISSION_DENIED, EXIT_SUCCESS,
};
use crate::tui::{self, TuiError, TuiOptions};

pub mod artifact;
pub(crate) mod attachments;
pub mod auth;
mod auth_backup;
mod auth_picker;
/// Shared syntax check for local sign-in and saved account labels.
pub use auth_picker::public_name as public_auth_name;
pub mod committed;
pub mod config;
mod confirm;
mod context;
pub mod debug;
mod discovery;
mod public_models;
pub use discovery::DiscoveryFormat;
mod display;
pub mod distribution;
mod export_pick;
mod final_output;
pub(crate) mod highlights;
mod interactive;
mod launch_session;
mod logging;
pub use logging::LogLevel;
mod masked;
use masked::read_masked_input;
mod opencode_json;
use opencode_json::RunStage;
mod output_schema;
mod progress;
pub mod prompt;
mod references;
pub use references::ReferenceCommand;
mod run_title;
mod session_pager;
pub use interactive::{InteractiveArgs, MiniArgs};
pub use launch_session::LaunchSession;
pub mod doctor;
pub mod history;
pub mod inventory;
pub mod mcp_add;
pub mod mcp_auth;
mod mcp_input;
mod mcp_label;
mod mcp_list;
pub mod mcp_skills;
mod mcp_timeout;
mod model;
pub mod search;
pub mod secrets;
pub mod session;
pub mod shell_completions;
pub mod stats;
mod stdin;
mod tool_progress;
mod transcript;
pub mod transfer;
mod ui_outline;
pub mod wizard;
pub mod worktree;

/// Binary name used by Clap help/version output.
pub const BIN_NAME: &str = "opencode-rs";

const PRIMARY_HELP: &str = "\
Choose build, plan or a custom primary. See agents list.\n\n\
New chats use the trusted global default_agent unless you pass\n\
--agent or --mode. A custom default must be an active global primary\n\
with no project override and no Allow or Ask rules. Missing or\n\
ineligible defaults use Build. Unsafe names or model IDs stop startup.\n\n\
A plan default uses the built-in agent in read-only mode.\n\
--agent plan runs read-only and selects plan.md if present.\n\
That file must define an active primary. To skip it, use\n\
--agent build --mode plan.";

const LAUNCH_MODE_HELP: &str = "\
Choose build or read-only plan. For a new chat, --mode alone\n\
uses the built-in primary. --agent plan conflicts with --mode build.\n\n\
Resuming or forking keeps the saved mode and agent unless overridden.\n\
Changes are saved to the selected chat or just the fork.\n\
Use --mode plan to keep the saved agent and work read-only.\n\
If the saved agent is gone, the built-in primary takes its place.";

/// CI assigns the same version to the desktop and both standalone CLI archives.
pub const CLI_VERSION: &str = match option_env!("TRUONGCODE_CLI_VERSION") {
    Some(value) => value,
    None => env!("CARGO_PKG_VERSION"),
};

/// Top-level Clap command. `command` is `None` for a bare `opencode-rs`
/// invocation, which runs the default [`Command::Tui`].
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = BIN_NAME,
    version = CLI_VERSION,
    propagate_version = true,
    args_conflicts_with_subcommands = true,
    subcommand_precedence_over_arg = true,
    about = "Local AI coding agent: headless runner and terminal UI",
    long_about = "opencode-rs is a native local AI coding agent.\n\nRun a single prompt with `opencode-rs run \"<prompt>\"`, inspect sessions, review changes, undo/redo snapshots, export or import session JSON, inspect MCP servers, agents and commands, list models or store provider API keys. With no subcommand the interactive TUI is started."
)]
pub struct Cli {
    /// Build and review this command interactively before running it.
    ///
    /// A terminal is required. Redirecting input cancels an empty debug
    /// or doctor form. The wizard never reads answers from a pipe.
    #[arg(long, global = true)]
    pub wizard: bool,
    /// File-only diagnostics for this invocation. Use none to disable.
    /// Overrides OPENCODE_RS_LOG and limits logging to TruongCode. Trace and
    /// debug logs can include local paths. Fatal uses the error level.
    #[arg(
        long,
        global = true,
        value_enum,
        ignore_case = true,
        value_name = "LEVEL"
    )]
    pub log_level: Option<LogLevel>,
    /// Print shell completions and exit without opening a project.
    #[arg(long, global = true, value_enum, value_name = "SHELL")]
    pub completions: Option<shell_completions::Shell>,
    /// Validate UI mockups in a Markdown reply or a standalone outline. Use - for stdin.
    #[arg(long, exclusive = true, value_name = "FILE|-")]
    pub check_ui: Option<PathBuf>,
    /// Print assistant UI mockup syntax and examples, optionally for one part.
    #[arg(long, exclusive = true, value_name = "PART", num_args = 0..=1)]
    pub ui_skill: Option<Option<String>>,
    /// Short alias for --version.
    #[arg(short = 'v', global = true, action = clap::ArgAction::Version, hide = true)]
    pub short_version: Option<bool>,
    /// Automatically approve Ask rules in this launch workspace. Explicit denials still apply.
    #[arg(long, aliases = ["yolo", "dangerously-skip-permissions"])]
    pub auto: bool,
    /// Options for an implicit interactive launch.
    #[command(flatten)]
    pub interactive: InteractiveArgs,
    /// Subcommand to run (defaults to `tui`).
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Available subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Launch the interactive terminal UI (default when no subcommand is given).
    Tui(InteractiveArgs),
    /// Launch a compact terminal session with bounded history replay.
    Mini(MiniArgs),
    /// Run one prompt headlessly and exit with a status code.
    Run(RunArgs),
    /// Show the release highlights bundled with this CLI, offline.
    Highlights {
        /// Print this version and its list of changes as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List local references or edit a trusted global name without reading folder contents.
    References {
        #[command(subcommand)]
        command: Option<ReferenceCommand>,
        /// Print a listing or change confirmation as JSON.
        #[arg(long, global = true)]
        json: bool,
    },
    /// Inspect the current Git repository and its worktrees.
    #[command(subcommand)]
    Worktree(worktree::WorktreeCommand),
    /// List all saved sessions across projects, newest first, or search top-level chats.
    Sessions(SessionsArgs),
    /// List, trace forks, archive, restore, export, import or delete local conversations.
    Session(session::SessionArgs),
    /// List and read versioned artifacts saved in a local chat.
    #[command(subcommand)]
    Artifact(artifact::ArtifactCommand),
    /// Summarize locally recorded usage and costs (current workspace, UTC year by default).
    Stats(stats::StatsArgs),
    /// Undo the latest still-undoable workspace snapshot of a session.
    Undo(UndoArgs),
    /// Redo the most recently undone workspace snapshot of a session.
    Redo(UndoArgs),
    /// Export a persisted session as deterministic T20 JSON (stdout or a file).
    Export(ExportArgs),
    /// Import an exported session JSON file as a new session in this workspace.
    Import(ImportArgs),
    /// Review session snapshots, uncommitted work, a branch or committed changes.
    Review(ReviewArgs),
    /// Register and inspect MCP servers or sign in/out with OAuth.
    Mcp(McpArgs),
    /// Inspect built-in and custom agents.
    Agents(AgentsArgs),
    /// Inspect built-in and custom slash commands.
    Commands(CommandsArgs),
    /// Review or selectively import local OpenCode preferences.
    #[command(subcommand)]
    Config(config::ConfigCommand),
    /// Inspect local paths, configuration sources and agents without starting a server.
    #[command(subcommand)]
    Debug(debug::DebugCommand),
    /// Check workspace, model, storage, language routes and MCP configuration offline.
    Doctor(DoctorArgs),
    /// Check for or install a signed standalone CLI release.
    Upgrade(distribution::UpgradeArgs),
    /// Remove the standalone CLI while keeping sessions, settings and the desktop app.
    Uninstall(distribution::UninstallArgs),
    /// List models from the model catalog.
    Models(ModelsArgs),
    /// Manage provider credentials (store, list or remove API keys).
    Auth(AuthArgs),
    /// Save a provider key or check its environment setting offline (same as auth login).
    Login(LoginArgs),
    /// Manage write-only env secrets injected into shell commands (T107).
    Secrets(SecretsArgs),
}

/// Output selection for a headless turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum RunFormat {
    /// Stream the answer and final summary to stdout and tool progress to stderr.
    Default,
    /// Emit one native AgentEvent per line, including worker events.
    Json,
    /// OpenCode-compatible JSON lines for parent steps, tool receipts and answers.
    #[value(name = "opencode", alias = "opencode-json")]
    OpenCode,
    /// Stream only the parent answer to stdout. Progress and costs go to stderr.
    Text,
    /// Stream the parent answer, tool status, short failed shell output and
    /// requested reasoning together. May include private text. Costs go to stderr.
    #[value(alias = "opencode-text")]
    Transcript,
    /// Print only the completed parent answer on success. Withhold partial
    /// and earlier steps. Progress and cost go to stderr.
    Final,
}

/// How a denied permission affects a completed run's exit status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum OnDenial {
    /// Exit with status 2 even if the agent answers.
    #[default]
    Fail,
    /// Allow success when the agent finishes with a verified reply.
    Continue,
}

/// One headless turn with a prompt, attachments or both.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
#[command(group(clap::ArgGroup::new("run_source").args(["continue_session","session"])))]
pub struct RunArgs {
    /// Prompt to send to the agent. Optional with --stdin, --context-file, --excerpt, --reference or --file.
    #[arg(required_unless_present_any = ["files", "stdin", "context_files", "excerpts", "references"])]
    pub prompt: Vec<String>,
    /// Run a fresh chat without saving session history, usage stats or undo.
    ///
    /// Uses the usual permissions. Workspace edits, shell commands, provider
    /// requests and charges still apply. Tools and services may keep their own
    /// logs. Explicit output files are saved. Temporary files may remain after
    /// a crash. The session ID cannot be resumed.
    #[arg(long, visible_alias = "no-session-persistence",
          conflicts_with_all = ["run_source", "fork", "archived", "title", "worktree"])]
    pub ephemeral: bool,
    /// Start a new Build chat in a fresh Git worktree based on HEAD.
    ///
    /// Worktrees skip default_agent and reject --agent plan and --mode plan.
    /// Use --worktree=name or let the CLI generate a name. Files supplied as
    /// arguments are read from the invoking directory. The new branch and
    /// checkout are retained. Project startup scripts are skipped.
    #[arg(short = 'w', long, value_name = "NAME", num_args = 0..=1, require_equals = true,
          default_missing_value = "", conflicts_with_all = ["run_source","fork"])]
    pub worktree: Option<String>,
    /// Read up to 1 MiB of UTF-8 text from a pipe or redirected file.
    ///
    /// Appends the input after the prompt on a new line. The combined text
    /// is sent to the provider and stored in session history unless --ephemeral is set.
    #[arg(long)]
    pub stdin: bool,
    /// Include a local UTF-8 text file as reference material. Repeat for multiple files.
    ///
    /// Up to 1 MiB of text across all context files, with at most 8 files
    /// including --file attachments. The provider receives each basename and
    /// contents after the prompt and stdin. Session history stores this text
    /// unless --ephemeral is set.
    #[arg(long = "context-file", value_name = "PATH")]
    pub context_files: Vec<PathBuf>,
    /// Send numbered lines from a visible workspace text file, such as src/main.rs#7-12.
    ///
    /// Use a relative path with #N or #N-M. Only the basename and selected
    /// lines go into the prompt and history. Up to 200 lines and 16 KiB per
    /// selection from a UTF-8 file up to 1 MiB. Repeat for more selections.
    /// Shares the --context-file limits. Read from the invoking workspace
    /// even with --worktree. Use --ephemeral to skip session history.
    #[arg(long = "excerpt", value_name = "PATH#N-M")]
    pub excerpts: Vec<String>,
    /// Attach a named local reference as text or a shallow folder listing.
    ///
    /// Use NAME or NAME/dir/ to send names only, or NAME/file.txt for text.
    /// Add #7 or #7-12 to a file for numbered lines (up to 200 lines,
    /// 16 KiB formatted, from a UTF-8 file up to 1 MiB).
    /// Repeat to attach more items. Shares the --context-file limits and
    /// history. Resolves in the invoking workspace, even with --worktree.
    /// Run opencode-rs references to list configured names.
    #[arg(long = "reference", value_name = "NAME[/PATH]")]
    pub references: Vec<String>,
    /// Attach UTF-8 text, PNG, JPEG, WebP, GIF, PDF, audio or video. May be repeated.
    /// With --format opencode, select regular files only. Other formats
    /// accept directories and attach only immediate, non-hidden file and folder
    /// names. Text and lists share the --context-file budget and precede media.
    ///
    /// Files are sent to the provider and stored in session history unless
    /// --ephemeral is set. Up to 8
    /// files (20 MiB total), including up to 4 images (8 MiB each, 16 MiB
    /// combined). Each PDF may be up to 16 MiB. Up to 4 recordings, 16 MiB
    /// each, on supported direct routes only. Audio supports WAV, MP3, M4A,
    /// OGG, FLAC and WebM. Video supports MP4, M4V, MOV and WebM.
    #[arg(short = 'f', long = "file", value_name = "PATH")]
    pub files: Vec<PathBuf>,
    /// Include small binary or non-UTF-8 --file inputs as base64 data URLs.
    ///
    /// Up to 16 KiB per binary file. Encoded text can use many tokens. It
    /// counts toward the same 1 MiB prompt context budget and stays in
    /// history unless --ephemeral is set. Images, documents and recordings
    /// still require their regular formats. --context-file stays text only.
    #[arg(long, requires = "files")]
    pub binary_files: bool,
    /// Continue the most recently updated unarchived top-level session in this workspace.
    #[arg(short = 'c', long = "continue", conflicts_with = "session")]
    pub continue_session: bool,
    /// Copy the selected parent conversation before continuing it.
    ///
    /// Requires --continue or --session. Model, agent and mode changes
    /// affect only the copy. The workspace itself is shared.
    #[arg(long, requires = "run_source")]
    pub fork: bool,
    /// Give a new or forked session a title (one line, up to 120 characters).
    ///
    /// Pass --title "" for a short title from the positional prompt alone.
    /// Uses up to 50 UTF-16 units plus ... if shortened, without including
    /// redirected input or file contents. The title is saved in history.
    /// With --format opencode, resuming without --fork ignores --title.
    #[arg(long, value_name = "TEXT")]
    pub title: Option<String>,
    /// Archive the new session or fork before sending the prompt.
    ///
    /// Archived sessions are skipped by --continue. Use --session to
    /// explicitly resume one without changing its archive status.
    /// With --format opencode, resuming without --fork ignores --archived.
    #[arg(long)]
    pub archived: bool,
    /// Continue a session by UUID or local name in this workspace.
    ///
    /// An unused name such as ses_review starts a new chat. Repeat the
    /// same name to continue it. Missing UUIDs never create a chat.
    #[arg(
        short = 's',
        long,
        value_name = "UUID|ses_NAME",
        conflicts_with = "continue_session"
    )]
    pub session: Option<LaunchSession>,
    /// Catalog ID or provider/ID, optionally followed by #variant.
    ///
    /// Exact catalog IDs take priority. Select #minimal, #low, #medium, #high,
    /// #xhigh or #max on supported models, or #default for the provider
    /// default. #persistent asks eligible Responses models to follow through
    /// and verify within the step limit. It can use more tokens.
    /// The variant applies to this turn only.
    ///
    /// For a continued session, omitting `--model` keeps the model recorded on
    /// the session (falling back to the configured mode model when it is no
    /// longer in the catalog). An explicit `--model` is persisted to the
    /// session for later continuations. A custom agent's configured model
    /// takes priority for its turns when available.
    #[arg(short = 'm', long, value_name = "ID")]
    pub model: Option<String>,
    /// Choose build or read-only plan for this chat.
    #[arg(long, value_enum, long_help = LAUNCH_MODE_HELP)]
    pub mode: Option<CliMode>,
    /// Select build, read-only plan or a custom primary.
    #[arg(long, value_name = "NAME", long_help = PRIMARY_HELP)]
    pub agent: Option<String>,
    /// Limit this parent turn to N model steps, including the final response.
    ///
    /// Only lowers the selected agent's limit for this run. With 1 step the
    /// agent answers without executing tools. The count excludes workers,
    /// provider retries and auxiliary requests such as titles and summaries.
    #[arg(long, visible_alias = "steps", value_name = "N")]
    pub max_steps: Option<std::num::NonZeroU32>,
    /// Cancel this turn after 1–86400 seconds (exit 124).
    ///
    /// Starts after reading the prompt and opening the session. Includes
    /// model requests, retries, approvals, tools and --wait-for-jobs waits.
    /// Cancellation is cooperative. Cleanup may take longer, and completed
    /// edits and provider charges remain. A finished reply is kept even if
    /// its optional title request times out. Omit for no turn deadline.
    #[arg(long, value_name="SECONDS",value_parser=clap::value_parser!(u32).range(1..=86400))]
    pub timeout: Option<u32>,
    /// Keep this run open for its own background jobs.
    ///
    /// Allow follow-up model calls within --max-steps to use completed
    /// results. The shared wait budget is 1–86400 seconds (default 300).
    /// It excludes ordinary model and tool execution. Omit this option
    /// to keep the normal one-shot shell lifetime.
    #[arg(long, value_name="SECONDS",num_args=0..=1,require_equals=true,
        default_missing_value="300",value_parser=clap::value_parser!(u32).range(1..=86400))]
    pub wait_for_jobs: Option<u32>,
    /// Auto-approve eligible `ask` requests. Denials still apply. Separately billed
    /// classifications require an exact approval and one-time prompts stay blocked.
    #[arg(long, visible_alias = "auto", aliases = ["yolo", "dangerously-skip-permissions"])]
    pub yes: bool,
    /// Choose the exit status after a denied request. The action stays blocked.
    /// Use continue to exit 0 for a completed reply. This option conflicts
    /// with --output-last-message, --output-schema and --format final only in continue mode.
    #[arg(long, value_enum, default_value_t = OnDenial::Fail)]
    pub on_denial: OnDenial,
    /// Choose streaming text, the final answer, a transcript, native JSON or OpenCode JSON lines.
    #[arg(long, value_enum, conflicts_with = "json")]
    pub format: Option<RunFormat>,
    /// With --format final, try once more if an unmetered text reply
    /// disconnects. Both attempts count as steps and may be billed.
    /// Excludes tools, reasoning, structured output and completed replies.
    #[arg(long)]
    pub retry_interrupted: bool,
    /// Include parent reasoning on stderr in default, text or final mode, on stdout in
    /// transcript mode or as opencode events. Human displays are limited to 64 KiB per run.
    /// The native JSON event stream always includes reasoning.
    #[arg(long)]
    pub thinking: bool,
    /// Show estimated input tokens by category for each completed parent step.
    ///
    /// Native JSON includes context_estimated events. Other formats write
    /// counts to stderr. These estimates do not affect usage or billing.
    #[arg(long)]
    pub context_usage: bool,
    /// Request Fast processing for this one turn on supported native models.
    /// Premium token rates apply (estimated 2x). Does not carry over to workers.
    #[arg(long)]
    pub fast: bool,
    /// Emit exactly one `AgentEvent` JSON object per line on stdout (same as --format json).
    #[arg(long)]
    pub json: bool,
    /// Save just the completed assistant answer to a new text file.
    /// Progress still streams to stdout. The parent directory must already
    /// exist. A denied, interrupted or incomplete turn writes no file.
    #[arg(long, short = 'o', value_name = "FILE")]
    pub output_last_message: Option<PathBuf>,
    /// Send a local JSON Schema (up to 32 KiB) to the primary provider.
    /// Use a closed object with every property required, typed arrays,
    /// primitives or string enums. Only the validated JSON answer goes
    /// to stdout, unless --json is set to stream all events as usual.
    /// Validation errors fail the run without another model request.
    #[arg(long, value_name = "FILE")]
    pub output_schema: Option<PathBuf>,
}

/// Session results can prioritize the most recently active conversations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SessionSort {
    /// Most recently updated conversation first.
    #[value(alias = "recent")]
    Updated,
    /// Title matches first, then number of hits. Requires --search.
    Relevance,
}

/// List recent sessions, optionally filtered by text or date.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SessionsArgs {
    /// Emit the session list as a JSON array.
    #[arg(long)]
    pub json: bool,
    /// Print plain text directly instead of opening the interactive session pager.
    /// Redirected input/output and JSON always bypass the pager.
    #[arg(long)]
    pub no_pager: bool,
    /// Print complete UUIDs for use with --session or session delete.
    #[arg(long)]
    pub full: bool,
    /// Only show archived top-level chats in the current workspace or selected project scope.
    #[arg(long)]
    pub archived: bool,
    /// Search session titles and transcripts (case-insensitive, at least 2 characters).
    #[arg(long, value_name = "QUERY")]
    pub search: Option<String>,
    /// Skip N eligible chats, newest first, before searching up to 500.
    /// Each batch is ranked separately. Use the offset printed on stderr to continue.
    #[arg(long, value_name = "N", requires = "search")]
    pub search_offset: Option<usize>,
    /// Skip N ranked matches within this search batch, before applying the limit.
    /// Keep the same filters and --search-offset. Reset to zero for the next batch.
    #[arg(long, value_name = "N", requires = "search")]
    pub match_offset: Option<usize>,
    /// Earliest update (ISO date or timestamp, UTC by default). Search uses title creation and message times.
    #[arg(long, value_name = "DATE")]
    pub since: Option<String>,
    /// Latest update or match, inclusive. A date includes the whole UTC day.
    #[arg(long, value_name = "DATE")]
    pub until: Option<String>,
    /// Order by activity or relevance (defaults to relevance for search, updated for lists).
    #[arg(long, value_enum)]
    pub sort: Option<SessionSort>,
    /// Maximum rows shown. Searches return up to 50 matches per page by default, capped at 100.
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
    /// Print one full session UUID per line, with no header, pager or previews.
    /// No matches produce an empty stdout. Search pagination notes go to stderr.
    #[arg(long, conflicts_with = "json")]
    pub ids: bool,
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

/// `opencode-rs export [session | --pick] [-o <file>] [--include-recordings] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ExportArgs {
    /// Session UUID or a local name such as ses_review in this workspace.
    /// Without a picker or ID, use the most recently updated active chat.
    #[arg(conflicts_with = "session_flag")]
    pub session: Option<LaunchSession>,
    /// Explicit alternative to a positional session UUID or local name.
    #[arg(long = "session", short = 's', value_name = "UUID|ses_NAME")]
    pub session_flag: Option<LaunchSession>,
    /// Choose from up to 50 recent active chats in this workspace.
    /// Uses interactive stdin and stderr. Stdout remains available for JSON.
    #[arg(long, conflicts_with_all = ["session", "session_flag"])]
    pub pick: bool,
    /// Export a structural summary without transcript text, files or identifying metadata.
    /// With --to-opencode, export an importable copy containing only redacted
    /// placeholders. The default native summary cannot be imported.
    #[arg(long)]
    pub sanitize: bool,
    /// Export OpenCode JSON with the title and visible user and assistant text.
    /// Pass a session ID in scripts. Omits files, tools, reasoning and settings.
    #[arg(long, conflicts_with = "include_recordings")]
    pub to_opencode: bool,
    /// Save a full chat containing audio or video, including the recording bytes.
    /// Select a session UUID or --pick in this workspace and a new local .json output.
    #[arg(long, requires = "output", conflicts_with = "sanitize")]
    pub include_recordings: bool,
    /// Save to a new file in an existing local directory outside the app
    /// profile. Existing files and links are never replaced.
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
    /// Path to a TruongCode or current OpenCode session JSON export.
    /// OpenCode imports include only visible conversation text by default.
    pub file: PathBuf,
    /// Existing workspace to import into. The input file remains relative to the invoking directory.
    #[arg(long, value_parser = interactive::directory, value_name = "PATH")]
    pub directory: Option<PathBuf>,
    /// Read an OpenCode export, including legacy formats. Required with --include-media.
    /// Tools, reasoning and settings are always omitted from OpenCode imports.
    #[arg(long)]
    pub from_opencode: bool,
    /// Include embedded user images, PDFs and recordings. Links are never opened.
    /// Continuing this chat may send these files to the selected model.
    #[arg(long, requires = "from_opencode")]
    pub include_media: bool,
    /// Skip an identical active conversation in this workspace. Compares the
    /// imported title, mode, model, content and supplied message times. IDs
    /// are ignored. If the bounded check is inconclusive, create a fresh chat.
    #[arg(long)]
    pub skip_existing: bool,
    /// Emit session metadata as JSON. With --skip-existing, skipped is true
    /// on a match (no session ID) or false for a newly imported conversation.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs review [session] [--source session|uncommitted|branch|committed] [--base <ref>] [--path <path>] [--ignore-whitespace] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ReviewArgs {
    /// Session UUID to review (session source default: the most recently
    /// updated session with a snapshot in this workspace; for git sources it is
    /// validated and carried into the JSON `session_id`).
    pub session: Option<Uuid>,
    /// What to compare: session snapshots (default), the Git working tree, or
    /// a comparison against a base branch with or without local edits.
    #[arg(long, value_enum, default_value_t = CliReviewSource::Session)]
    pub source: CliReviewSource,
    /// Exact local or remote-tracking branch for branch and committed reviews.
    /// Defaults to the detected main branch. Use a full ref for ambiguous names.
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    /// Review a workspace-relative file or folder before applying the file
    /// limit. Names match literally, including either end of a rename.
    #[arg(long, value_name = "PATH")]
    pub path: Option<String>,
    /// Ignore whitespace changes when comparing Git sources.
    #[arg(long)]
    pub ignore_whitespace: bool,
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
    /// Committed changes only, from the merge base to HEAD.
    Committed,
}

impl CliReviewSource {
    /// Wire and storage spelling of this review source.
    pub const fn as_str(self) -> &'static str {
        match self {
            CliReviewSource::Session => "session",
            CliReviewSource::Uncommitted => "uncommitted",
            CliReviewSource::Branch => "branch",
            CliReviewSource::Committed => "committed",
        }
    }

    const fn as_storage_source(self) -> ReviewSource {
        match self {
            CliReviewSource::Session => ReviewSource::Session,
            CliReviewSource::Uncommitted => ReviewSource::Uncommitted,
            CliReviewSource::Branch => ReviewSource::Branch,
            CliReviewSource::Committed => ReviewSource::Committed,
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

/// `opencode-rs mcp auth [server] [--no-browser] [--paste-redirect] [--timeout <seconds>]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct McpAuthArgs {
    /// Global Streamable HTTP server name. Omit on a terminal to choose one.
    pub server: Option<String>,
    /// Print the authorization URL and wait instead of opening the system browser.
    #[arg(long)]
    pub no_browser: bool,
    /// Open the link on another device and paste the resulting loopback URL privately here (terminal only).
    #[arg(long)]
    pub paste_redirect: bool,
    /// Seconds to wait for the browser callback before timing out (default 300).
    #[arg(long, value_name = "SECONDS", default_value_t = 300)]
    pub timeout: u64,
}

/// `opencode-rs mcp logout <server>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct McpLogoutArgs {
    /// Name of the saved MCP sign-in to remove.
    pub server: String,
    /// Keep the local sign-in unless the authorization server confirms revocation (HTTP 200).
    #[arg(long)]
    pub require_revocation: bool,
}

/// Output options for `opencode-rs mcp list`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct McpListArgs {
    /// Emit the full server inventory as JSON.
    #[arg(long)]
    pub json: bool,
    /// Show only server names and live status. Enabled servers still connect.
    #[arg(long, conflicts_with = "json")]
    pub short: bool,
    /// Show compact status and one pending snapshot on stderr if connections take time.
    #[arg(long, conflicts_with = "json")]
    pub progress: bool,
}

/// `opencode-rs mcp <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum McpCommand {
    /// Register a trusted global MCP server without connecting to it.
    Add(mcp_add::McpAddArgs),
    /// List trusted global servers and effective timeouts. Connect enabled servers for live counts.
    List(McpListArgs),
    /// Inspect skills from enabled global MCP registrations with explicit Skills access.
    Skills(mcp_skills::McpSkillsArgs),
    /// Sign in to a remote HTTP MCP server with OAuth 2.1 (authorization code + PKCE).
    Auth(McpAuthArgs),
    /// Show, set or clear a local nickname for a current MCP sign-in, without connecting.
    Label(mcp_label::McpLabelArgs),
    /// Sign out of an MCP server. By default, delete local tokens even if revocation fails.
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
    /// Print one reusable --model choice per line. Uses the exact model ID
    /// when another model owns its provider/ID spelling. Omits retired models.
    /// With --discover, lists gateway previews that may require setup first.
    /// With --available, prints the exact remote IDs accepted by --add.
    #[arg(long, conflicts_with = "json")]
    pub ids: bool,
    /// Preview a gateway model list without saving changes. Uses this provider's key.
    #[arg(long, value_enum, num_args=0..=1, default_missing_value="openai", requires="provider")]
    pub discover: Option<DiscoveryFormat>,
    /// Find missing tool-capable models on the public OpenRouter or Vercel
    /// gateway list. Anonymous, read-only, no account or default changes.
    #[arg(long, requires = "provider", conflicts_with_all = ["discover", "add", "anonymous", "yes"])]
    pub available: bool,
    /// Add one exact --available ID to a connected gateway without switching
    /// models. Only the public list is fetched, without a key.
    #[arg(long, value_name = "REMOTE_ID", requires = "provider", conflicts_with_all = ["discover", "ids", "anonymous"])]
    pub add: Option<String>,
    /// Save the specified model without prompting. Required with --json or
    /// when adding outside an interactive terminal.
    #[arg(long, requires = "add", conflicts_with_all = ["discover", "anonymous","ids"])]
    pub yes: bool,
    /// Fetch the model list without a saved key or environment credentials.
    #[arg(long, requires = "discover")]
    pub anonymous: bool,
    /// Limit the listing to one configured provider.
    #[arg(long, value_name = "ID")]
    pub provider: Option<String>,
    /// Emit the catalog as JSON.
    #[arg(long)]
    pub json: bool,
}

/// Output selection for the credential inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AuthListFormat {
    Default,
    Json,
}

/// List connected providers without showing credentials.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AuthListArgs {
    /// Show stored provider keys, effective environment bindings, and saved
    /// MCP sign-ins. This is a local inventory and never connects to servers.
    #[arg(long)]
    pub connected: bool,
    /// Print JSON without any credential values.
    #[arg(long, conflicts_with = "format")]
    pub json: bool,
    /// Choose a table or structured JSON.
    #[arg(long, value_enum)]
    pub format: Option<AuthListFormat>,
}

/// Save a local API key or check for an environment key. Never put a key in argv.
/// The first input line can contain up to 16384 bytes before the line ending.
#[derive(Clone, PartialEq, Eq, Args)]
pub struct LoginArgs {
    /// Catalog provider ID. Omit to choose in a terminal. When global MCP
    /// sign-ins are available, the picker offers those too. In a terminal
    /// you can also name a global MCP server or login group exactly. A
    /// provider ID takes precedence. Use --method api for catalog providers
    /// only. For --method mcp supply the global
    /// login group name instead.
    pub provider: Option<String>,
    /// Save and select a named local key, retaining the previous profile.
    #[arg(long)]
    pub profile: Option<String>,
    /// Review the profile change before entering an API key. Repeat for each field.
    ///
    /// Use --answer action=create --answer profile=work to save a new profile.
    /// Use action=replace with the exact saved profile name, or action=current
    /// alone to rotate the selected profile. Missing fields require a terminal.
    /// Profile names use 1–64 ASCII letters, digits, dots, dashes or underscores.
    /// Never put a key in an answer. Enter it privately or pipe it to stdin.
    ///
    /// With --method mcp use non-secret group fields instead. Supply strings
    /// directly and use JSON for other values, including lists of choices.
    #[arg(
        long,
        value_name = "FIELD=VALUE",
        conflicts_with = "profile",
        allow_hyphen_values = true
    )]
    pub answer: Vec<String>,
    /// Use key (also "API key"), api or api-key to save a key.
    /// An environment key takes precedence. Login for an environment-only
    /// provider checks the variable without prompting or changing saved accounts.
    ///
    /// Use env with an exact provider ID to check for a nonblank environment
    /// key offline. This never prompts, saves a key or verifies it with the
    /// provider. Omit --profile and --answer for this check.
    ///
    /// Use profile in a terminal to create a named key or replace a saved
    /// one. Choose an action and a profile before entering the key. Omit
    /// --profile and --answer for this guided login.
    ///
    /// Use browse in a terminal to choose from global MCP sign-ins,
    /// MCP forms and API providers. Omit the provider, --profile and --answer.
    /// Selecting MCP requires a separate browser confirmation.
    ///
    /// Use mcp with a named sign-in group from global config.toml. Each set of
    /// answers selects one existing MCP server. Answers stay local. For
    /// example, given registered servers east and west, use these settings
    ///
    /// [mcp.logins.team]
    /// fields = [{ key="region", type="string", options=["us","eu"], required=true }]
    /// routes = [{ server="east", answers={region="us"} }, { server="west", answers={region="eu"} }]
    ///
    /// Run opencode-rs auth login team --method mcp --answer region=eu
    #[arg(long, verbatim_doc_comment, value_parser = LoginMethod)]
    pub method: Option<String>,
    /// Print the MCP authorization link on stderr for manual sign-in.
    /// Required for --method mcp without a terminal. Also supported when
    /// choosing MCP with --method browse. Never share the link.
    #[arg(long, requires = "method")]
    pub no_browser: bool,
}

#[derive(Clone)]
struct LoginMethod;

impl LoginMethod {
    const METHODS: [&'static str; 7] = ["api", "api-key", "env", "profile", "browse", "mcp", "key"];

    // The connected-account ID and its label refer to the same key flow.
    // Keep exact spellings for methods that select other login flows.
    fn key_id(method: &str) -> Option<&'static str> {
        (method.eq_ignore_ascii_case("key") || method.eq_ignore_ascii_case("API key"))
            .then_some("key")
    }
}

impl clap::builder::TypedValueParser for LoginMethod {
    type Value = String;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<String, clap::Error> {
        if let Some(id) = value.to_str().and_then(Self::key_id) {
            return Ok(id.into());
        }
        clap::builder::PossibleValuesParser::new(Self::METHODS).parse_ref(cmd, arg, value)
    }

    fn possible_values(
        &self,
    ) -> Option<Box<dyn Iterator<Item = clap::builder::PossibleValue> + '_>> {
        Some(Box::new(
            Self::METHODS
                .into_iter()
                .map(clap::builder::PossibleValue::new),
        ))
    }
}

impl Command {
    fn login_args(&self) -> Option<&LoginArgs> {
        match self {
            Self::Login(args)
            | Self::Auth(AuthArgs {
                command: AuthCommand::Login(args),
            }) => Some(args),
            _ => None,
        }
    }
}

impl LoginArgs {
    fn mcp_group(&self) -> bool {
        self.method.as_deref() == Some("mcp")
    }

    fn validate_browser(&self) -> Result<(), &'static str> {
        if self.no_browser && !self.mcp_group() && self.method.as_deref() != Some("browse") {
            return Err("Use --no-browser only with --method mcp or --method browse.");
        }
        if self.mcp_group() && (self.profile.is_some() || self.provider.is_none()) {
            return Err("Supply a global MCP login group name and omit --profile.");
        }
        Ok(())
    }

    fn checks_environment(&self) -> bool {
        self.method.as_deref() == Some("env")
    }

    fn guided_profile(&self) -> bool {
        self.method.as_deref() == Some("profile")
    }
}

impl std::fmt::Debug for LoginArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginArgs")
            .field("answer_count", &self.answer.len())
            .finish_non_exhaustive()
    }
}

/// `opencode-rs auth <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AuthArgs {
    /// Auth action to perform.
    #[command(subcommand)]
    pub command: AuthCommand,
}

/// Manage stored API-key profiles and their encrypted backups.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum AuthCommand {
    /// Back up saved profiles encrypted with a passphrase entered in a terminal.
    Export {
        /// Catalog provider ID, or use --all to back up every saved provider.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        provider: Option<String>,
        /// Include every saved provider. Environment keys and keychain entries are excluded.
        #[arg(long)]
        all: bool,
        /// New backup file. Does not overwrite existing files.
        #[arg(
            short,
            long,
            value_name = "FILE",
            required_unless_present = "stdout",
            conflicts_with = "stdout"
        )]
        output: Option<PathBuf>,
        /// Write the encrypted backup to redirected stdout. No plaintext export.
        ///
        /// Keep stdin and stderr on the terminal for both passphrase prompts.
        /// Use --output for a protected file that cannot overwrite an existing backup.
        /// Use auth import to restore the encrypted stream.
        #[arg(long)]
        stdout: bool,
    },
    /// Restore encrypted profiles or import OpenCode keys. Keeps existing profiles and active selections.
    Import {
        /// File from auth export. Omit to read encrypted bytes from redirected stdin.
        ///
        /// For shell redirection, run opencode-rs auth import < profiles.bin
        ///
        /// Redirect only the encrypted backup (up to 1 MiB). Keep stdout and stderr on
        /// the same terminal and enter the passphrase there only when prompted.
        /// Input must finish within one minute with no pause longer than five seconds.
        file: Option<PathBuf>,
        /// Import API keys for one bundled provider from your OpenCode auth export JSON.
        ///
        /// Use a trusted file or redirect the JSON on stdin. The input contains secrets.
        /// Run auth import --opencode openai --dry-run accounts.json to preview.
        /// Review the provider and counts in a terminal before saving. Custom routes and
        /// environment-only providers are rejected. Each source ID gets a stable opencode-
        /// profile name. New providers require an active key. Existing selections stay.
        /// Labels, metadata, OAuth accounts and other providers are not imported.
        #[arg(long, value_name = "PROVIDER")]
        opencode: Option<String>,
        /// Check the input and count new and existing profiles without saving.
        #[arg(long)]
        dry_run: bool,
    },
    /// Save a provider key from a hidden prompt or stdin, or check the environment offline.
    Login(LoginArgs),
    /// Select a saved local API-key profile. Environment variables still take precedence.
    Switch {
        /// Provider ID. Omit in a terminal to choose from saved providers.
        provider: Option<String>,
        /// Profile name. Omit in a terminal to choose from saved profiles.
        profile: Option<String>,
    },
    /// Sign out of a saved account without changing environment credentials.
    ///
    /// In an interactive terminal, run `auth logout` with no arguments to
    /// choose a provider or a current MCP OAuth sign-in. MCP sign-out asks
    /// for confirmation before requesting token revocation and removing
    /// the local account. Named arguments select providers only by default.
    /// Use --mcp SERVER to sign out of a specific MCP server. By default,
    /// this deletes the local sign-in even if revocation fails.
    Logout {
        /// Sign out of this saved MCP server instead of a provider.
        #[arg(long, value_name="SERVER", conflicts_with_all=["provider", "account", "profile"])]
        mcp: Option<String>,
        /// Keep the local sign-in unless the authorization server confirms revocation (HTTP 200).
        #[arg(long, requires="mcp", conflicts_with_all=["provider", "account", "profile"])]
        require_revocation: bool,
        /// Provider ID. Omit to choose in a terminal.
        provider: Option<String>,
        /// Profile name. Required for multiple profiles outside a terminal.
        #[arg(
            value_name = "PROFILE",
            conflicts_with = "profile",
            requires = "provider"
        )]
        account: Option<String>,
        /// Supply the profile name as an option instead.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Store a provider API key in `auth.toml` (read from stdin, never echoed).
    /// Provide one line of up to 16384 bytes.
    Set {
        /// Provider id from the model catalog (for example `anthropic`).
        provider: String,
    },
    /// List catalog providers and key presence/source (never prints key values).
    List(AuthListArgs),
    /// Remove all stored profiles for one provider (environment keys are untouched).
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
    /// Allow changes within the selected agent's permissions.
    Build,
    /// Read-only planning mode.
    Plan,
}

impl CliMode {
    // Resolve the mode before checking worktrees, choosing a model or
    // preparing tools. Even a project-supplied plan.md cannot turn a
    // request to plan into a writable launch.
    fn requested(mode: Option<Self>, agent: Option<&str>) -> Result<Option<Self>, FlagError> {
        if agent.map(str::trim) != Some("plan") {
            return Ok(mode);
        }
        if mode == Some(Self::Build) {
            return Err(FlagError::new(
                "mode",
                "--agent plan is read-only and cannot be used with --mode build.",
            ));
        }
        Ok(Some(Self::Plan))
    }

    /// Map to the core [`AgentMode`].
    pub const fn as_agent_mode(self) -> AgentMode {
        match self {
            CliMode::Build => AgentMode::Build,
            CliMode::Plan => AgentMode::Plan,
        }
    }
}

// The wizard may display these messages before any workspace or account
// is opened. Keep both the Clap field and the explanation independent of
// potentially sensitive argument values.
#[derive(Debug)]
struct FlagError {
    field: &'static str,
    message: &'static str,
}

impl FlagError {
    fn new(field: &'static str, message: &'static str) -> Self {
        Self { field, message }
    }
}

impl From<FlagError> for CliError {
    fn from(issue: FlagError) -> Self {
        Self::Message(issue.message.into())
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

const FORK_SOURCE_REQUIRED: &str = "--fork requires --continue or --session";

impl Cli {
    fn missing_fork_source(&self) -> bool {
        matches!(&self.command, Some(Command::Run(args))
            if args.format == Some(RunFormat::OpenCode)
                && args.fork && args.session.is_none() && !args.continue_session)
    }
}

/// Run the parsed CLI, printing errors to stderr, and return the process exit code.
pub async fn run(cli: Cli) -> i32 {
    // The command builder consumes this bit before dispatch. An embedder
    // passing an unreviewed parse must never execute a partial invocation.
    if cli.wizard {
        eprintln!("Use the interactive command wizard before running this command.");
        return EXIT_ERROR;
    }
    if cli.missing_fork_source() {
        // A closed consumer must not turn this startup error into a success.
        let _ = print_listing(|out| opencode_json::startup_failure(out, FORK_SOURCE_REQUIRED));
        return EXIT_ERROR;
    }
    if let Some(path) = cli.check_ui {
        return ui_outline::check(&path);
    }
    if let Some(name) = cli.ui_skill {
        return ui_outline::guide(name.as_deref());
    }
    if let Some(shell) = cli.completions {
        return match shell_completions::generate(shell, &mut io::stdout().lock()) {
            Ok(()) => EXIT_SUCCESS,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => EXIT_SUCCESS,
            Err(error) => {
                eprintln!("Could not print completions: {error}");
                EXIT_ERROR
            }
        };
    }
    // The root launch option never grants access to a subcommand.
    let auto = cli.auto && cli.command.is_none();
    let mut command = cli.command.unwrap_or(Command::Tui(cli.interactive));
    if let Command::Run(args) = &mut command {
        // In OpenCode these are creation options. Ignore them before
        // --title="" can defer logging or derive a title from input.
        if args.ignores_creation_options() {
            args.title = None;
            args.archived = false;
        }
    }
    if let Command::Session(args) = &command {
        if let Err(issue) = args.validate_list() {
            eprintln!("error: {}", issue.message);
            return EXIT_ERROR;
        }
    }
    if let Command::Stats(args) = &command {
        if let Err(message) = args.validate_scope() {
            eprintln!("{message}");
            return EXIT_ERROR;
        }
    }
    let login = command.login_args();
    if let Some(args) = login {
        if let Err(reason) = args.validate_browser() {
            eprintln!("{reason}");
            return EXIT_ERROR;
        }
    }
    if !login.is_some_and(|args| args.checks_environment() || args.mcp_group())
        && !matches!(
            &command,
            Command::Upgrade(_)
                | Command::Uninstall(_)
                | Command::Highlights { .. }
                | Command::Mcp(McpArgs {
                    command: McpCommand::Skills(_)
                })
        )
    {
        opencode_integrations::config::provider_roots::capture();
        // Check explicit agents and prompt-derived titles before creating
        // a log. Opening an existing chat also defers implicit diagnostics
        // until the interactive launch has validated the selection.
        let check_launch = match &command {
            Command::Run(args) => args.agent.is_some() || args.title.as_deref() == Some(""),
            Command::Tui(args) => args.defer_logging(cli.log_level),
            Command::Mini(args) => args.interactive.defer_logging(cli.log_level),
            _ => false,
        };
        let explicit_log_only = matches!(
            &command,
            Command::Run(_)
                | Command::Doctor(_)
                | Command::Stats(_)
                | Command::Sessions(_)
                | Command::Export(_)
                | Command::Import(_)
                | Command::Undo(_)
                | Command::Redo(_)
                | Command::Debug(_)
                | Command::References { .. }
                | Command::Models(ModelsArgs { discover: None, .. })
                | Command::Agents(AgentsArgs {
                    command: AgentsCommand::List(_)
                })
                | Command::Commands(CommandsArgs {
                    command: CommandsCommand::List(_)
                })
                | Command::Auth(AuthArgs {
                    command: AuthCommand::List(_)
                })
                | Command::Secrets(SecretsArgs {
                    command: SecretsCommand::List(_)
                })
                | Command::Worktree(worktree::WorktreeCommand::List { .. })
                | Command::Review(_)
                | Command::Artifact(_)
        ) || matches!(&command, Command::Session(args) if args.explicit_log_only())
            || login.is_some_and(|args| args.profile.is_some());
        if !check_launch
            && !matches!(&command, Command::Run(args) if args.ephemeral)
            && !matches!(&command, Command::Session(args) if args.creates_session())
            && login.is_none_or(|args| args.answer.is_empty() && !args.guided_profile())
            && (!explicit_log_only || cli.log_level.is_some())
        {
            logging::init(cli.log_level);
        }
    }
    // A launch can construct a runtime, terminal and agent in one call.
    // Keep their state out of the platform main thread's entry future.
    match Box::pin(dispatch(command, auto, cli.log_level)).await {
        Ok(code) => code,
        Err(error) => {
            if let Some(code) = tui::terminal::prompt_exit() {
                return code;
            }
            eprintln!("error: {}", display::prose(&error.to_string()));
            if let CliError::Runtime(RuntimeError::Config(ConfigError::MissingApiKey(missing))) =
                &error
            {
                print_missing_key_hint(missing);
            }
            EXIT_ERROR
        }
    }
}

async fn dispatch(
    command: Command,
    auto: bool,
    log_level: Option<LogLevel>,
) -> Result<i32, CliError> {
    let chat_command = matches!(
        &command,
        Command::Run(_) | Command::Tui(_) | Command::Mini(_)
    );
    let result = match command {
        Command::Tui(args) => Box::pin(interactive::launch(args, auto, log_level)).await,
        Command::Mini(args) => Box::pin(interactive::launch_mini(args, log_level)).await,
        Command::Worktree(operation) => worktree::command(operation).await,
        Command::Run(args) => {
            let compatible = args.format == Some(RunFormat::OpenCode);
            let mut stage = RunStage::Options;
            let result = Box::pin(run_command(args, &mut stage, log_level)).await;
            if compatible && !matches!(stage, RunStage::Streaming) {
                if let Err(error) = &result {
                    // Startup failed even if the consumer has closed its pipe.
                    // Never fall back to the original, potentially private diagnostic.
                    print_listing(|out| stage.report(out, error))?;
                    return Ok(EXIT_ERROR);
                }
            }
            result
        }
        Command::References { command, json } => references::run(command, json),
        Command::Sessions(args) => sessions_command(args, SessionInventory::Global).await,
        Command::Session(args) => session::command(args, log_level.is_some()).await,
        Command::Artifact(args) => artifact::command(args),
        Command::Stats(args) => stats::command(args),
        Command::Undo(args) => undo_command(args).await,
        Command::Redo(args) => redo_command(args).await,
        Command::Export(args) => export_command(args, export_pick::Mode::Required).await,
        Command::Import(args) => import_command(args, None).await,
        Command::Review(args) => review_command(args).await,
        Command::Mcp(args) => mcp_command(args).await,
        Command::Agents(args) => agents_command(args).await,
        Command::Commands(args) => commands_command(args).await,
        Command::Config(args) => config::command(args),
        Command::Debug(args) => debug::command(args).await,
        Command::Doctor(args) => doctor_command(args).await,
        Command::Highlights { json } => highlights::command(json),
        Command::Upgrade(args) => distribution::upgrade(args).await,
        Command::Uninstall(args) => distribution::uninstall(args),
        Command::Models(args) => models_command(args).await,
        Command::Auth(args) => auth_command(args).await,
        Command::Login(args) => login_command(args).await,
        Command::Secrets(args) => secrets::secrets_command(args).await,
    };
    // A damaged session or transcript can put stored text into a SQLite
    // or decoding error. Let OpenCode classify the typed startup error
    // above before choosing a safe diagnostic for the terminal.
    if chat_command {
        result.map_err(chat_storage_error)
    } else {
        result
    }
}

fn chat_storage_error(error: CliError) -> CliError {
    match &error {
        CliError::Storage(row)
        | CliError::Runtime(RuntimeError::Storage(row))
        | CliError::Tui(TuiError::Runtime(RuntimeError::Storage(row)))
            if !matches!(row, StorageError::UnsupportedSchema { .. }) =>
        {
            session::history_unavailable()
        }
        _ => error,
    }
}

// ---------------------------------------------------------------------------
// Logging (file-only; never stdout)
// ---------------------------------------------------------------------------

fn print_missing_key_hint(missing: &MissingApiKey) {
    if missing.env_only {
        return; // The typed message already names the only supported source.
    }
    eprintln!(
        "hint: export {}=<key> or run `opencode-rs auth set {}`",
        missing.env_var, missing.provider_id
    );
}

// ---------------------------------------------------------------------------
// `run`
// ---------------------------------------------------------------------------

struct RunSetup<'a> {
    stage: &'a mut RunStage,
    reviewed_agent: ReviewedAgent,
    attachments: Vec<UserAttachment>,
    output: final_output::RunOutput,
}

const DENIAL_OUTPUT_CONFLICT: &str =
    "--on-denial continue cannot be used with --output-last-message or --output-schema.";

impl RunArgs {
    fn resumes_parent(&self) -> bool {
        // A name may be new. Check creation flags for that case after
        // looking up the current workspace, before any provider setup.
        !self.fork && (self.continue_session || matches!(self.session, Some(LaunchSession::Id(_))))
    }

    fn ignores_creation_options(&self) -> bool {
        self.format == Some(RunFormat::OpenCode) && !self.ephemeral && self.resumes_parent()
    }

    fn validate_denial_output(&self) -> Result<(), FlagError> {
        if self.on_denial == OnDenial::Continue && self.format == Some(RunFormat::Final) {
            return Err(FlagError::new("on_denial","--on-denial continue cannot be used with --format final. Use --format text for a streamed answer."));
        }
        if self.on_denial == OnDenial::Continue
            && (self.output_last_message.is_some() || self.output_schema.is_some())
        {
            return Err(FlagError::new("on_denial", DENIAL_OUTPUT_CONFLICT));
        }
        Ok(())
    }

    fn validate_launch(&self) -> Result<Option<CliMode>, FlagError> {
        if self
            .timeout
            .is_some_and(|seconds| !(1..=86400).contains(&seconds))
        {
            return Err(FlagError::new(
                "timeout",
                "--timeout must be between 1 and 86400 seconds.",
            ));
        }
        if self.retry_interrupted
            && (self.format != Some(RunFormat::Final) || self.output_schema.is_some() || self.json)
        {
            return Err(FlagError::new("retry_interrupted",
                "--retry-interrupted requires --format final without --output-schema. An additional attempt may be billed."));
        }
        if self.format == Some(RunFormat::Transcript) && (self.output_schema.is_some() || self.json)
        {
            return Err(FlagError::new("format", "Use --format text or json for structured answers. A transcript includes tool activity."));
        }
        let mode = CliMode::requested(self.mode, self.agent.as_deref())?;
        if self.resumes_parent() && !self.ignores_creation_options() {
            self.check_resumed_flags()?;
        }
        Ok(mode)
    }

    fn check_resumed_flags(&self) -> Result<(), FlagError> {
        if self.archived {
            return Err(FlagError::new("archived", "--archived only applies to new sessions and forks. Use session archive <UUID> for an existing session."));
        }
        if self.title.is_some() {
            return Err(FlagError::new(
                "title",
                "--title only applies to new sessions. Use --fork to name a copy.",
            ));
        }
        Ok(())
    }

    fn validate_prompt(&self, attached: bool, output_requested: bool) -> Result<(), FlagError> {
        if attached || self.prompt.iter().any(|text| !stdin::is_blank(text)) {
            return Ok(());
        }
        let message = if self.ephemeral {
            "--ephemeral requires a prompt or attachment."
        } else if self.fast {
            "Fast mode requires a prompt or attachment."
        } else if output_requested {
            "Saving or validating a final answer requires a prompt or attachment."
        } else {
            "A run requires a prompt or attachment."
        };
        Err(FlagError::new("prompt", message))
    }
}

async fn run_command(
    mut args: RunArgs,
    stage: &mut RunStage,
    log_level: Option<LogLevel>,
) -> Result<i32, CliError> {
    // Keep callers constructing RunArgs directly subject to the same
    // conflicts as Clap, before reading stdin or selecting local files.
    if args.ephemeral
        && (args.continue_session
            || args.session.is_some()
            || args.fork
            || args.archived
            || args.title.is_some()
            || args.worktree.is_some())
    {
        return Err(CliError::Message(
            "--ephemeral requires a new chat without --continue, --session, --fork, --archived, --title or --worktree.".into(),
        ));
    }
    if let Err(issue) = args.validate_denial_output() {
        *stage = RunStage::DenialOutputConflict;
        return Err(issue.into());
    }
    args.mode = args.validate_launch()?;
    let mut title_prompt = None;
    if let Some(title) = args.title.as_deref() {
        if title.chars().any(char::is_control) {
            return Err(CliError::Message(
                "--title must be a single line without control characters.".into(),
            ));
        }
        args.title = Some(if title.is_empty() {
            let source = runtime::config_paths(&runtime::current_workspace_root()?)?;
            let prompt = args.prompt.join(" ");
            let title = run_title::derive(&source, &prompt)?;
            title_prompt = Some(prompt);
            title
        } else {
            tui::sessions::validate_session_title(title)
                .map_err(|error| CliError::Message(format!("invalid --title: {error}")))?
        });
    }
    *stage = RunStage::Output;
    let output = final_output::RunOutput::load(&args)?;
    // Keep the original --file order for diagnostics, even though text
    // is added to the prompt before the separately validated media parts.
    let compatible = args.format == Some(RunFormat::OpenCode);
    let has_context = !args.context_files.is_empty()
        || !args.excerpts.is_empty()
        || !args.references.is_empty()
        || args
            .files
            .iter()
            .any(|path| attachments::media_type(path).is_none());
    let mut context_bytes = 0;
    if args.stdin || has_context {
        let mut text = (!args.prompt.is_empty()).then(|| args.prompt.join(" "));
        if args.stdin {
            *stage = RunStage::Input;
            text = Some(stdin::read_prompt(text)?);
        }
        if has_context {
            *stage = RunStage::Attachments;
            let (with_context, bytes) =
                context::append(text, &args, compatible.then_some(&mut *stage))?;
            context_bytes = bytes;
            text = Some(with_context);
        }
        args.prompt = text.into_iter().collect();
    }
    *stage = RunStage::Attachments;
    let attachments = attachments::load(
        &args.files,
        context_bytes,
        compatible.then_some(&mut *stage),
    )?;
    if let Err(issue) = args.validate_prompt(!attachments.is_empty(), output.requested()) {
        *stage = RunStage::Input;
        return Err(issue.into());
    }
    *stage = RunStage::Workspace;
    let source = runtime::current_workspace_root()?;
    if let Some(target) = &output.file {
        // Worktrees share the same application directories. Refuse these
        // paths before creating a checkout or opening the session database.
        let paths = runtime::config_paths(&source)?;
        *stage = RunStage::Output;
        target.outside_profile(&paths, args.ephemeral)?;
        *stage = RunStage::Workspace;
    }
    let workspace_root = worktree::resolve(source, &args).await?;
    let workspace_key = normalize_path(&workspace_root);
    let paths = runtime::config_paths(&workspace_root)?;
    if let Some(prompt) = title_prompt {
        // A new checkout has its own project values. Also refresh after a
        // possible wait on stdin, always using just the original arguments.
        if args.worktree.is_some() || args.stdin {
            *stage = RunStage::Options;
            args.title = Some(run_title::derive(&paths, &prompt)?);
        }
        // An explicit diagnostic level still applies to later startup errors.
        if log_level.is_some() && args.agent.is_none() {
            logging::init(log_level);
        }
    }
    let mut options = RuntimeOptions::new(workspace_root);
    options.headless_output = true;
    let existing = if args.ephemeral {
        options.ephemeral = true;
        None
    } else {
        *stage = RunStage::Session;
        // A missing history is an empty lookup. Only the runtime may create
        // one, after it has resolved the requested model. A new chat with an
        // explicit agent still checks the agent before touching a store.
        if args.agent.is_none() || args.session.is_some() || args.continue_session {
            options.repository = SqliteRepository::open_existing(runtime::database_path(&paths))
                .map_err(runtime::history_open_error)?;
        }
        resolve_continued_session(
            options.repository.as_ref(),
            &workspace_key,
            args.session.as_ref(),
            args.continue_session,
            args.fork,
            true,
        )?
    };
    if existing.is_some() && !args.fork && matches!(args.session, Some(LaunchSession::Named(_))) {
        if args.format == Some(RunFormat::OpenCode) {
            args.title = None;
            args.archived = false;
        } else {
            args.check_resumed_flags()?;
        }
    }

    let permission_mode = if args.yes {
        PermissionMode::AutoApprove
    } else {
        PermissionMode::NonInteractive
    };
    *stage = RunStage::Model;
    let loaded = ConfigLoader::new(paths).load()?;
    let explicit_agent = args.agent.is_some();
    *stage = RunStage::Agent;
    // A worktree requested a new Build chat before creating its checkout.
    let (mode, agent) = launch_primary(
        &loaded,
        existing.as_ref(),
        args.mode,
        args.agent.as_deref(),
        args.worktree.is_none(),
    )?;
    args.agent = agent;
    *stage = RunStage::Model;
    let mut options = options
        .with_mode(mode)
        .with_permission_mode(permission_mode);
    let mut missing_model = false;
    let mut variant = None;
    if let Some(requested) = &args.model {
        let (id, selected) = model::resolve(&loaded.catalog, requested)?;
        options = options.with_model(id);
        variant = selected;
    } else if let Some(session) = existing.as_ref() {
        // A removed model falls back within this snapshot. Never build a
        // second runtime or reload agent definitions for that fallback.
        if let Some(id) = saved_launch_model(&loaded, &session.model_id)? {
            options = options.with_model(id);
        } else {
            missing_model = true;
        }
    }
    // Check the selected route, including a configured default, before
    // validating an agent or opening the implicit log. This needs no key.
    let implicit_log = !args.ephemeral && log_level.is_none();
    if implicit_log || args.agent.is_some() {
        match options.model.as_deref() {
            Some(id) => loaded.resolve_model(id)?,
            None => loaded.resolve_mode_model(mode)?,
        };
    }
    *stage = RunStage::Agent;
    let reviewed_agent = review_launch_agent(
        &loaded,
        options.repository.as_ref(),
        existing.as_ref(),
        args.agent.as_deref(),
        args.session.is_some(),
    )?;
    if explicit_agent {
        if !args.ephemeral && log_level.is_some() {
            logging::init(log_level);
        }
        if !args.ephemeral && existing.is_none() {
            options.repository =
                SqliteRepository::open_existing(runtime::database_path(&loaded.paths))
                    .map_err(runtime::history_open_error)?;
        }
    }
    *stage = RunStage::Model;
    let check_route = args.fast || !attachments.is_empty();
    if implicit_log && !check_route {
        logging::init(None);
    }
    let prepared = runtime::PreparedRuntime::new(options, loaded)?;
    if check_route {
        // Resolve credentials and custom model fallbacks once. An impossible
        // request must not start MCP, snapshots, or a new local history.
        *stage = RunStage::Agent;
        validate_run_route(
            &prepared.primary_models(),
            reviewed_agent.selected.as_deref(),
            &args,
            missing_model,
            &attachments,
            stage,
        )?;
        *stage = RunStage::Model;
        if implicit_log {
            logging::init(None);
        }
    }
    if args.ephemeral {
        let _ = writeln!(
            io::stderr().lock(),
            "Temporary run. No saved chat, usage stats or undo. Edits, tool actions, provider charges and requested output files still apply."
        );
    }
    let mut runtime = Runtime::build_prepared(prepared).await?;

    let result = Box::pin(run_with_runtime(
        &mut runtime,
        &args,
        existing,
        mode,
        missing_model,
        variant,
        RunSetup {
            stage,
            reviewed_agent,
            attachments,
            output,
        },
    ))
    .await;
    // T81: a one-shot `run` exits after its turn; stop any background shell the
    // turn left running so no process group outlives the CLI invocation.
    runtime.shutdown_background_shells().await;
    runtime.shutdown().await;
    result
}

// A fresh explicit agent must validate before accessing the profile.
// Otherwise check existing history now, but leave creation to a valid
// terminal launch with a resolved model and completed setup.
fn launch_repository(
    paths: &ConfigPaths,
    check_agent: bool,
    needs_session: bool,
) -> Result<Option<SqliteRepository>, CliError> {
    if check_agent && !needs_session {
        return Ok(None);
    }
    session::existing_repository(paths)
}

fn latest_continuation(
    repository: Option<&SqliteRepository>,
    workspace_key: &str,
) -> Result<Continuation, CliError> {
    let Some(repository) = repository else {
        return Ok(Continuation::Empty);
    };
    // The interactive caller can keep an unsent draft, including an explicit
    // prompt without a fork source. A failed selection still stops the launch.
    Ok(repository.latest_run_continuation(workspace_key)?)
}

/// Resolve `--session` / `--continue` against the workspace's persisted
/// top-level sessions. `None` means a new session.
fn resolve_continued_session(
    repository: Option<&SqliteRepository>,
    workspace_key: &str,
    session: Option<&LaunchSession>,
    resume: bool,
    fork: bool,
    can_create_named: bool,
) -> Result<Option<SessionRecord>, CliError> {
    if let Some(source) = session {
        let id = match source {
            LaunchSession::Id(id) => *id,
            LaunchSession::Named(name) => {
                let row = repository
                    .map(|db| db.named_session(name, workspace_key))
                    .transpose()?
                    .flatten();
                if row.is_none() && (fork || !can_create_named) {
                    let message = if fork {
                        "--fork requires an existing named session."
                    } else {
                        "Named session not found. Include --prompt with a message to start it."
                    };
                    return Err(CliError::Message(message.to_owned()));
                }
                return Ok(row);
            }
        };
        let repository = repository.ok_or(RuntimeError::SessionNotFound(id))?;
        let Some(session) = repository.get_session(id)? else {
            return Err(RuntimeError::SessionNotFound(id).into());
        };
        if session.workspace_path != workspace_key {
            return Err(CliError::Message(format!(
                "session `{id}` belongs to a different workspace (`{}`); the current workspace is `{workspace_key}`",
                session.workspace_path
            )));
        }
        // Internal workers must resume through their parent, which supplies
        // the delegated role, tool restrictions and permission context.
        if session.parent_id.is_some() {
            let option = if fork { "--fork" } else { "--session" };
            return Err(CliError::Message(format!(
                "{option} requires a top-level session. Resume this worker from its parent."
            )));
        }
        return Ok(Some(session));
    }
    if resume {
        // Archive status only affects automatic selection. An explicit UUID
        // above can resume an archived conversation without unarchiving it.
        return match latest_continuation(repository, workspace_key)? {
            Continuation::Found(session) => Ok(Some(session)),
            Continuation::Archived => Err(
                CliError::Message(
                    "no sessions to continue in this workspace. All conversations are archived. Use `opencode-rs sessions --archived --full` to find one and resume it with --session.".into()
                ),
            ),
            Continuation::Empty => Err(CliError::Message(format!(
                "no sessions to continue in this workspace (`{workspace_key}`); run `opencode-rs run \"<prompt>\"` to start a new session"
            ))),
        };
    }
    if fork {
        return Err(CliError::Message(FORK_SOURCE_REQUIRED.into()));
    }
    Ok(None)
}

struct ReviewedAgent {
    source: Option<RunSelection>,
    selected: Option<String>,
}

fn launch_changed() -> CliError {
    CliError::Message("The selected chat changed during startup. Reopen the chat.".into())
}

/// Retain the saved selection even when an explicit choice replaces it.
/// Only the active agent's model must resolve.
fn review_launch_agent(
    loaded: &LoadedConfig,
    repository: Option<&SqliteRepository>,
    existing: Option<&SessionRecord>,
    requested: Option<&str>,
    explicit_session: bool,
) -> Result<ReviewedAgent, CliError> {
    let source = match existing {
        Some(session) => Some(
            repository
                .ok_or_else(session::history_unavailable)?
                .review_run_selection(
                    session,
                    &normalize_path(&loaded.paths.workspace_root),
                    explicit_session,
                )
                .map_err(|_| session::history_unavailable())?
                .ok_or_else(launch_changed)?,
        ),
        None => None,
    };
    let selected = match requested {
        Some(name) => primary_agent(loaded.custom_agents.values(), name, &loaded.paths)?,
        None => source
            .as_ref()
            .and_then(RunSelection::agent)
            .map(str::to_owned),
    };
    runtime::primary_override(loaded, selected.as_deref())
        .map_err(|message| CliError::Message(message.into()))?;
    Ok(ReviewedAgent { source, selected })
}

/// Repeat the launch check against the actual wired agents before
/// applying an override, forking a chat or writing its selection.
fn resolve_requested_agent(runtime: &Runtime, requested: &str) -> Result<Option<String>, CliError> {
    primary_agent(
        runtime
            .custom_agents
            .iter()
            .map(|custom| &custom.definition),
        requested,
        &runtime.loaded.paths,
    )
}

/// Old chats can outlive retired model IDs. If the catalog still declares
/// a model, its provider is part of the selection. An incomplete entry is
/// not permission to route this chat through the workspace default.
fn saved_launch_model(loaded: &LoadedConfig, id: &str) -> Result<Option<String>, CliError> {
    match loaded.resolve_model(id) {
        Ok(route) => Ok(Some(route.model.id.clone())),
        Err(ConfigError::UnknownModel { .. }) => Ok(None),
        Err(ConfigError::UnknownProvider { .. }) => Err(CliError::Message(
            "The saved model's provider is missing. Restore it or choose another model with --model.".into(),
        )),
        Err(error) => Err(error.into()),
    }
}

/// Apply a trusted preference only to a fresh direct launch. A saved
/// Build chat without an agent is itself a selection. The built-in Plan
/// preference must also stay independent of any workspace plan.md.
fn launch_primary(
    loaded: &LoadedConfig,
    saved: Option<&SessionRecord>,
    mode: Option<CliMode>,
    agent: Option<&str>,
    direct: bool,
) -> Result<(AgentMode, Option<String>), CliError> {
    if direct && saved.is_none() && mode.is_none() && agent.is_none() {
        if let Some((mode, name)) = loaded.default_primary_agent() {
            if name == "build" {
                return Ok((mode, None));
            }
            let model = loaded
                .custom_agents
                .get(name)
                .and_then(|agent| agent.model.as_deref());
            if !tui::state::agent_label_check(&loaded.paths)
                .is_some_and(|safe| safe(name) && model.is_none_or(safe))
            {
                return Err(CliError::Message(
                    "Cannot verify the default agent. Choose a primary with --agent.".into(),
                ));
            }
            return Ok((mode, Some(name.to_owned())));
        }
    }
    let mode = mode
        .map(CliMode::as_agent_mode)
        .or_else(|| saved.map(|session| session.mode))
        .unwrap_or_default();
    let agent = resolve_plan_alias(agent, loaded.plan_file_present).map(str::to_owned);
    Ok((mode, agent))
}

/// The default primary in Plan mode has no saved custom agent. Keep
/// the selection explicit so it replaces a previous primary on resume.
/// Leave custom entries to normal validation, including inactive ones.
fn resolve_plan_alias(agent: Option<&str>, plan_file_present: bool) -> Option<&str> {
    match agent.map(str::trim) {
        Some("plan") if !plan_file_present => Some("build"),
        name => name,
    }
}

fn primary_agent<'a>(
    definitions: impl Iterator<Item = &'a CustomAgentDefinition>,
    requested: &str,
    paths: &ConfigPaths,
) -> Result<Option<String>, CliError> {
    let requested = requested.trim();
    if requested.is_empty() {
        return Err(CliError::Message(
            "agent name must not be empty (use `--agent build` for the built-in primary)"
                .to_owned(),
        ));
    }
    if requested == "build" {
        return Ok(None);
    }
    let mut available = vec!["build"];
    let mut subagent = false;
    for definition in definitions {
        if definition.mode.is_primary_selectable() {
            if definition.name == requested {
                return Ok(Some(requested.to_owned()));
            }
            available.push(&definition.name);
        } else if definition.name == requested {
            subagent = true;
        }
    }
    if !subagent && requested == "plan" {
        return Err(CliError::Message(
            "unknown agent `plan`: plan.md is unavailable. Check that definition or use --mode plan with --agent build.".into(),
        ));
    }
    // Resolve exact names before filtering diagnostics. A private primary
    // remains selectable, but must not appear as a suggestion for another.
    let check = runtime::reference_text_check(paths);
    available.retain(|name| *name == "build" || public_launch_name(name, check.as_ref()));
    let available = available.join(", ");
    let requested = launch_label(requested, check.as_ref());
    if subagent {
        return Err(CliError::Message(format!(
            "agent `{requested}` is a subagent and cannot be selected as the main agent (available primary agents: {available})"
        )));
    }
    Err(CliError::Message(format!(
        "unknown agent `{requested}`: not a loaded custom primary agent (available primary agents: {available})"
    )))
}

/// Match the desktop fork title convention, including the 120-character limit.
pub(crate) fn run_fork_title(source: &str) -> String {
    const SUFFIX: &str = " (fork)";
    let base = match source.trim() {
        "" => "Untitled session",
        title => title,
    };
    let title = base
        .chars()
        .take(tui::sessions::MAX_SESSION_TITLE_CHARS - SUFFIX.len())
        .collect::<String>();
    format!("{}{SUFFIX}", title.trim_end())
}

/// Interactive startup keeps these on the private screen. A headless run
/// keeps its existing diagnostic stream separate from the answer.
enum LaunchNotice {
    Warning(String),
    Forked { source: Uuid, target: Uuid },
}

impl LaunchNotice {
    fn stderr(self) {
        match self {
            Self::Warning(message) => eprintln!("warning: {message}"),
            Self::Forked { source, target } => eprintln!("Forked session {source} into {target}"),
        }
    }
}

/// Guard a whole batch of notices with the same local credential check.
/// Never open a store per service, or while draining events. Launches
/// without labels (including ordinary JSON runs) need no additional read.
struct LaunchDisplay<F> {
    emit: F,
    paths: ConfigPaths,
    names: std::sync::OnceLock<Option<TaskTextCheck>>,
}

impl<F: FnMut(LaunchNotice)> LaunchDisplay<F> {
    fn new(paths: &ConfigPaths, emit: F) -> Self {
        Self {
            emit,
            paths: paths.clone(),
            names: std::sync::OnceLock::new(),
        }
    }

    fn name<'a>(&self, value: &'a str) -> std::borrow::Cow<'a, str> {
        let check = self
            .names
            .get_or_init(|| runtime::reference_text_check(&self.paths));
        launch_label(value, check.as_ref())
    }

    fn report(&mut self, notice: LaunchNotice) {
        (self.emit)(notice);
    }

    fn into_check(self) -> Option<TaskTextCheck> {
        self.names
            .into_inner()
            .unwrap_or_else(|| runtime::reference_text_check(&self.paths))
    }
}

/// Check one public provider and all its profile labels against a fresh
/// local snapshot. Return the effective environment override only when the
/// entire group can be displayed. Never retain this check after a review.
pub fn auth_label_check<'a>(
    loaded: &'a LoadedConfig,
    accounts: &'a opencode_integrations::config::AuthFile,
) -> Option<impl Fn(&str, &[&str]) -> Option<bool> + 'a> {
    // Every label is compared with all stored keys, including accounts
    // absent from the current catalog. Bound the entire review together.
    accounts
        .providers
        .values()
        .try_fold(auth_picker::MAX_CHOICES, |remaining, account| {
            remaining.checked_sub(account.profile_names().len())
        })?;
    if runtime::offline_catalog(&loaded.paths)? != loaded.catalog {
        return None;
    }
    let labels = loaded.paths.profile_label_check(accounts)?;
    let env = auth::Environment::capture(&loaded.catalog).ok()?;
    let oauth = opencode_integrations::mcp::OAuthTokenStore::for_paths(&loaded.paths)
        .ok()?
        .inspect_servers()?;
    Some(move |id: &str, profiles: &[&str]| {
        let public = |value: &str| {
            public_auth_name(value)
                && labels(value)
                && !env.private(accounts, value)
                && !auth::browse::private(value, &loaded.config.mcp_servers, &oauth)
        };
        (profiles.len() <= auth_picker::MAX_CHOICES
            && public(id)
            && profiles.iter().copied().all(public))
        .then(|| env.active(&loaded.catalog, id))
    })
}

fn public_launch_name(value: &str, check: Option<&TaskTextCheck>) -> bool {
    value.len() <= 256
        && auth_picker::public_name(value)
        && !value.contains("://")
        && !value.contains(['@', '?', '=', '`'])
        && check.is_some_and(|allowed| allowed(value))
}

fn launch_label<'a>(value: &'a str, check: Option<&TaskTextCheck>) -> std::borrow::Cow<'a, str> {
    if public_launch_name(value, check) {
        display::label(value)
    } else {
        "[hidden]".into()
    }
}

/// Keep the final capability check and the subsequent launch bound to
/// the same primary selection. An explicit Build overrides a saved agent.
struct SessionSelection {
    existing: Option<SessionRecord>,
    explicit_agent: Option<Option<String>>,
    stored: Option<String>,
}

fn read_session_selection(
    runtime: &Runtime,
    existing: Option<SessionRecord>,
    requested_agent: Option<&str>,
) -> Result<SessionSelection, CliError> {
    // Validate `--agent` before any session mutation: an invalid name must
    // never clear or rewrite the persisted sidecar.
    let explicit_agent: Option<Option<String>> = match requested_agent {
        Some(requested) => Some(resolve_requested_agent(runtime, requested)?),
        None => None,
    };
    let stored = match &existing {
        Some(session) => runtime
            .repository
            .review_run_selection(session, &runtime.workspace_key, true)
            .map_err(|_| session::history_unavailable())?
            .ok_or_else(launch_changed)?
            .agent()
            .map(str::to_owned),
        None => None,
    };
    Ok(SessionSelection {
        existing,
        explicit_agent,
        stored,
    })
}

/// Apply the same agent selection and session changes in both CLI modes.
/// A new session is left to the caller so its event subscriber is ready.
fn select_session(
    runtime: &Runtime,
    existing: Option<SessionRecord>,
    mode: AgentMode,
    requested_agent: Option<&str>,
    reviewed_agent: &ReviewedAgent,
    fork: bool,
    display: &mut LaunchDisplay<impl FnMut(LaunchNotice)>,
) -> Result<(Option<SessionRecord>, Option<String>), CliError> {
    let selection = read_session_selection(runtime, existing, requested_agent)?;
    apply_session_selection(
        runtime,
        selection,
        reviewed_agent,
        mode,
        fork,
        None,
        display,
    )
}

fn apply_session_selection(
    runtime: &Runtime,
    selection: SessionSelection,
    reviewed_agent: &ReviewedAgent,
    mode: AgentMode,
    fork: bool,
    title: Option<&str>,
    display: &mut LaunchDisplay<impl FnMut(LaunchNotice)>,
) -> Result<(Option<SessionRecord>, Option<String>), CliError> {
    let SessionSelection {
        existing,
        explicit_agent,
        stored,
    } = selection;
    // A running integration may have changed the saved selection or the
    // catalog. Keep the earlier media diagnostics, then check the exact agent
    // and its declared route before any fork, mode change or first message.
    let current = explicit_agent.as_ref().unwrap_or(&stored).as_deref();
    if current != reviewed_agent.selected.as_deref()
        || stored.as_deref() != reviewed_agent.source.as_ref().and_then(RunSelection::agent)
    {
        return Err(CliError::Message(
            "The saved agent changed during startup. Reopen the chat.".into(),
        ));
    }
    runtime::primary_override(&runtime.loaded, current)
        .map_err(|message| CliError::Message(message.into()))?;
    let (existing, agent) = match existing {
        Some(mut session) => {
            let review = reviewed_agent.source.as_ref().ok_or_else(launch_changed)?;
            let source_id = session.id;
            let agent = match &explicit_agent {
                Some(selected) => selected.clone(),
                None => stored
                    .as_ref()
                    .filter(|name| runtime.custom_primary_agent(name).is_some())
                    .cloned(),
            };
            if fork {
                let target = opencode_storage::repository::NewSession::new(
                    &session.workspace_path,
                    &runtime.model.id,
                )
                .with_title(
                    title
                        .map(str::to_owned)
                        .unwrap_or_else(|| run_fork_title(&session.title)),
                )
                .with_mode(mode);
                session = runtime
                    .repository
                    .fork_reviewed_run(review, target, agent.as_deref())
                    .map_err(|error| match error {
                        opencode_storage::history::HistoryError::StaleFork => launch_changed(),
                        opencode_storage::history::HistoryError::Storage(_) => {
                            session::history_unavailable()
                        }
                        other => {
                            CliError::Message(format!("cannot fork session `{source_id}`: {other}"))
                        }
                    })?
                    .session;
            } else {
                session = runtime
                    .repository
                    .apply_run_selection(review, mode, &runtime.model.id, agent.as_deref())
                    .map_err(|_| session::history_unavailable())?
                    .ok_or_else(launch_changed)?;
            }
            if let Some(stale) = stored
                .as_deref()
                .filter(|_| explicit_agent.is_none() && agent.is_none())
            {
                display.report(LaunchNotice::Warning(format!(
                    "session `{source_id}` was using agent `{}`, which is no longer loaded; continuing with the build agent",
                    display.name(stale)
                )));
            }
            if fork {
                display.report(LaunchNotice::Forked {
                    source: source_id,
                    target: session.id,
                });
            }
            (Some(session), agent)
        }
        None => (None, explicit_agent.flatten()),
    };
    // Only the final, selected primary may cause a fallback. A preferred
    // model can be present in the catalog but lack a usable provider key.
    if agent
        .as_deref()
        .is_some_and(|name| runtime.exact_primary_model(name).is_none())
    {
        display.report(LaunchNotice::Warning(
            "Agent model unavailable. Using the selected chat model.".into(),
        ));
    }
    Ok((existing, agent))
}

fn validate_run_route<'a>(
    models: &runtime::PrimaryModels<'a>,
    candidate: Option<&str>,
    args: &RunArgs,
    fallback: bool,
    attachments: &[UserAttachment],
    stage: &mut RunStage,
) -> Result<&'a ModelSpec, CliError> {
    let name = candidate.unwrap_or("build");
    let model = models.effective_model_for_agent(name);
    if !attachments.is_empty() {
        *stage = RunStage::Attachments;
        if attachments
            .iter()
            .any(|file| matches!(file, UserAttachment::Recording(_)))
            && (fallback
                || models
                    .exact_primary_model(name)
                    .is_none_or(|selected| selected.id != model.id)
                || args.model.is_some() && model.id != models.selected.id)
        {
            return Err(CliError::Message("Recording input requires the selected agent and model. Resolve model overrides or fallback first.".into()));
        }
        opencode_core::agent::validate_model_attachments(model, attachments)
            .map_err(|error| CliError::Message(error.to_string()))?;
    }
    if args.fast {
        *stage = RunStage::Model;
        let effective = models.exact_primary_model(name)
            .ok_or_else(|| CliError::Message("Fast mode requires the original agent and its model. Select --agent build or restore the missing configuration.".into()))?;
        if fallback || (args.model.is_some() && effective.id != models.selected.id) {
            return Err(CliError::Message("Fast mode requires the selected model. Resolve the model override or fallback first.".into()));
        }
        if !models.supports_fast_model(effective) {
            return Err(CliError::Message("Fast mode is unavailable on this model and provider. Omit --fast to use the default tier.".into()));
        }
    }
    Ok(model)
}

/// Apply `--agent` / model / mode handling for the run, print non-fatal
/// warnings, then drive one turn through [`execute_run`].
async fn run_with_runtime(
    runtime: &mut Runtime,
    args: &RunArgs,
    existing: Option<SessionRecord>,
    mode: AgentMode,
    missing_model: bool,
    variant: Option<model::Variant>,
    setup: RunSetup<'_>,
) -> Result<i32, CliError> {
    let attachments = &setup.attachments;
    let mut display = LaunchDisplay::new(&runtime.loaded.paths, LaunchNotice::stderr);
    for outcome in &runtime.mcp_outcomes {
        if let McpServerOutcome::Failed { name, .. } = outcome {
            // Transport failures may contain a URL, arguments or remote text.
            eprintln!(
                "warning: MCP server `{}` was skipped. Check its configuration with mcp list.",
                display.name(name)
            );
        }
    }
    let model_warning = existing.as_ref().filter(|_| missing_model).map(|session| {
        format!(
            "warning: session `{}` was recorded with model `{}`, which is no longer in the model catalog; using the configured mode model instead",
            session.id, display.name(&session.model_id)
        )
    });

    *setup.stage = RunStage::Session;
    let selection = read_session_selection(runtime, existing, args.agent.as_deref())?;
    if args.fast || !attachments.is_empty() {
        let candidate = selection
            .explicit_agent
            .as_ref()
            .unwrap_or(&selection.stored);
        // A saved primary can change while project services start. Recheck
        // the live selection before changing history or issuing a paid request.
        let model = validate_run_route(
            &runtime.primary_models(),
            candidate.as_deref(),
            args,
            missing_model,
            attachments,
            setup.stage,
        )?;
        if model.input_media.as_ref().and_then(|rules| rules.pdf)
            == Some(opencode_core::PdfInput::Gateway)
            && attachments
                .iter()
                .any(|file| matches!(file, UserAttachment::Document(_)))
        {
            eprintln!("warning: the gateway may charge for PDF parsing on each request.");
        }
    }

    *setup.stage = RunStage::Session;
    let (existing, agent) = apply_session_selection(
        runtime,
        selection,
        &setup.reviewed_agent,
        mode,
        args.fork,
        args.title.as_deref(),
        &mut display,
    )?;
    if let Some(warning) = model_warning {
        eprintln!("{warning}");
    }
    model::apply_launch_variant(
        runtime,
        agent.as_deref(),
        args.model.as_deref(),
        variant,
        &mut display,
    );
    Box::pin(execute_run(runtime, existing, agent, args, setup, display)).await
}

/// Run one turn, render its events, and return the exit code.
///
/// `existing` is `Some` for a continued session (`--continue` / `--session`):
/// its persisted history is loaded by the runner, the title is left alone, and
/// the session's `updated_at` is touched after the attempt. `agent` is the
/// custom primary agent selected for this session (`None` = Build).
async fn execute_run(
    runtime: &mut Runtime,
    existing: Option<SessionRecord>,
    agent: Option<String>,
    args: &RunArgs,
    setup: RunSetup<'_>,
    display: LaunchDisplay<impl FnMut(LaunchNotice)>,
) -> Result<i32, CliError> {
    let RunSetup {
        stage,
        attachments,
        output,
        ..
    } = setup;
    *stage = RunStage::Session;
    let opencode = args.format == Some(RunFormat::OpenCode);
    let json = opencode || args.json || args.format == Some(RunFormat::Json);
    let auto_approve = args.yes;
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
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
        None => runtime.create_launch_session(
            args.title.as_deref().unwrap_or_default(),
            agent.as_deref(),
            args.session.as_ref().and_then(LaunchSession::name),
        )?,
    };
    if args.archived {
        // Only fresh rows reach this branch. No user prompt or tool call
        // should run until the newly created chat is marked archived.
        session::set_archived(
            &runtime.repository,
            session.id,
            &runtime.workspace_key,
            true,
        )?;
    }
    let effective_mode = session.mode;
    if resumed {
        eprintln!(
            "Continuing session {} ({}, {}, agent {})",
            session.id,
            effective_mode,
            display.name(&session.model_id),
            display.name(agent.as_deref().unwrap_or("build"))
        );
    }
    let input = Arc::new(mcp_input::RunInput::new(session.id));
    runtime.attach_mcp_form_handler(input.clone());
    let mut runner = runtime
        .runner_for_agent(&session, agent.as_deref())
        .with_one_shot_titles()
        .with_context_estimates(args.context_usage);
    if let Some(limit) = args.max_steps {
        runner = runner.with_parent_step_limit(limit);
    }
    if let Some(seconds) = args.wait_for_jobs {
        runner = runner.with_job_wait(std::time::Duration::from_secs(u64::from(seconds)));
    }
    if args.retry_interrupted {
        runner = runner.with_interrupted_text_retry();
    }
    if let Some(schema) = &output.schema {
        runner = runner.with_output_schema(schema.as_value().clone());
    }
    let ctrl_c = runtime::spawn_ctrl_c_canceller(&runner);

    let turn_done = Arc::new(Notify::new());
    let mut renderer = EventRenderer::new(json);
    renderer.thinking = args.thinking;
    if json {
        drop(display);
    } else {
        renderer.tool_names = display.into_check();
    }
    renderer.configure_reply(args.format, output.schema.is_some());
    if opencode {
        // Once the parent renderer owns the stream, it also owns its only
        // terminal error, including late failures during answer delivery.
        *stage = RunStage::Streaming;
        renderer.opencode = Some(
            opencode_json::Stream::new(session.id, args.thinking)
                .with_adapter(runner.config().provider.name()),
        );
    }
    if !json && renderer.text.is_none() && !args.yes && !args.stdin && !output.requested() {
        renderer.waiting = progress::Line::for_run(&runtime.loaded.paths.data_dir);
    }
    let printer = render_events(
        &mut receiver,
        &mut renderer,
        Arc::clone(&turn_done),
        session.id,
    );
    let turn = async {
        let prompt = args.prompt.join(" ");
        let run = async {
            if args.fast {
                Box::pin(runner.run_turn_with_fast_mode(&prompt, attachments)).await
            } else {
                Box::pin(runner.run_turn_with_attachments(&prompt, attachments)).await
            }
        };
        // Time only the active turn. A slow reader draining the final
        // events must not turn a completed answer into a timeout.
        tokio::pin!(run);
        let (result, expired) = match args.timeout {
            Some(seconds) => {
                let limit = std::time::Duration::from_secs(u64::from(seconds));
                match tokio::time::timeout(limit, &mut run).await {
                    Ok(result) => (result, None),
                    Err(_) => {
                        // Keep the pinned future alive to record interrupted
                        // tools, usage and the ordinary terminal event. A
                        // signal that arrived first keeps its exit status.
                        let expired = (!runner.is_cancelled()).then_some(seconds);
                        runner.cancel();
                        (run.await, expired)
                    }
                }
            }
            None => (run.await, None),
        };
        turn_done.notify_one();
        (result, expired)
    };
    let execution = async { tokio::join!(turn, printer) };
    #[cfg(unix)]
    let ((turn_result, print_result), terminated) = {
        tokio::pin!(execution);
        tokio::select! {
            result = &mut execution => (result, false),
            Some(()) = terminate.recv() => {
                // Drain the same turn and its events before the normal runtime
                // shutdown, including process-group and MCP cleanup.
                runner.cancel();
                (execution.await, true)
            }
        }
    };
    #[cfg(not(unix))]
    let ((turn_result, print_result), terminated) = (execution.await, false);
    let (turn_result, expired) = turn_result;
    // Even a failed launch without a terminal event must leave a clean line.
    renderer.waiting = None;
    ctrl_c.abort();

    // A failed provider call still counts as activity. The original chat
    // may meanwhile have moved, changed mode or been replaced.
    if let Err(error) = runtime.repository.touch_run_session(&session) {
        tracing::warn!(%error, session = %session.id, "failed to touch the session updated_at");
    }
    // A consumer of the progress stream may have stopped after
    // reading the session id. The requested file is independent.
    let unanswered = input.unanswered();
    let saving = output.file.is_some();
    let progress = |result: io::Result<()>| match result {
        Err(e) if saving && e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    };
    if let Err(error) = progress(print_result) {
        // An incomplete progress stream must not end in a success record. An
        // explicit file can still use the independently verified final answer.
        if saving && !unanswered {
            if let Ok(outcome) = &turn_result {
                if runtime::exit_code_for(outcome, runtime.permission_tracker.is_denied())
                    == EXIT_SUCCESS
                {
                    output.deliver(&runtime.repository, outcome, true)?;
                }
            }
        }
        return Err(error.into());
    }

    let outcome = match turn_result {
        Ok(outcome) => outcome,
        Err(error) => {
            if let Some(stream) = &mut renderer.opencode {
                // Once a parent was selected, even a rejected first message
                // belongs to it. Keep storage diagnostics (including paths
                // and database-supplied text) off both output streams.
                if matches!(&error, opencode_core::agent::AgentError::Storage(message)
                    if !opencode_storage::repository::is_runner_recovery_hint(message))
                {
                    progress(stream.fail(
                        &mut io::stdout().lock(),
                        "unknown",
                        "The local session history could not be read or saved.",
                    ))?;
                    return Ok(EXIT_ERROR);
                }
                progress(stream.turn_failed(
                    &mut io::stdout().lock(),
                    &error,
                    output.schema.is_some(),
                ))?;
            } else {
                progress(renderer.end_answer())?;
            }
            return Err(RuntimeError::from(error).into());
        }
    };

    let denied = runtime.permission_tracker.is_denied();
    let code = runtime::exit_code_for(&outcome, denied);
    let timeout = expired
        .filter(|_| code == runtime::EXIT_CANCELLED)
        .map(|seconds| format!("Run timed out after {seconds}s."));
    // This changes only the final status. Keep the actual denial in tool
    // receipts, human summaries and any success-only delivery decisions.
    let continued = code == EXIT_PERMISSION_DENIED
        && args.on_denial == OnDenial::Continue
        && !terminated
        && !unanswered
        && !renderer.coverage.lagged
        && !output.requested()
        && outcome.session_id == session.id
        && outcome.steps > 0
        && final_output::completed_answer(&runtime.repository, &outcome).is_ok();
    // A model may recover from the tool error and complete its turn. Keep
    // the genuine events, but do not deliver a successful final answer.
    let input_failed = code == EXIT_SUCCESS && unanswered;
    if !json {
        // Each CLI invocation owns a fresh runner. Its store also receives
        // usage from bound turns and worker requests, including the optional
        // title after TurnFinished. Do not infer totals from session dates.
        renderer.coverage.additional = runner.config().store.auxiliary_totals();
    }
    progress(renderer.finish(&outcome, denied, input_failed))?;
    if code == EXIT_SUCCESS && !unanswered && output.requested() {
        if let Err(error) = output.deliver(&runtime.repository, &outcome, json) {
            if let Some(stream) = &mut renderer.opencode {
                progress(stream.fail(&mut io::stdout().lock(), "unknown", &error.to_string()))?;
            }
            return Err(error);
        }
    }
    if renderer.text.is_some() || args.format == Some(RunFormat::Final) {
        // Final-only and schema answers are delivered once above.
        renderer.summary(io::stderr().lock(), &outcome, denied, input_failed)?;
    }
    if let Some(stream) = &mut renderer.opencode {
        if let Some(message) = &timeout {
            progress(stream.fail(&mut io::stdout().lock(), "interrupted", message))?;
        } else {
            progress(stream.finish(
                &mut io::stdout().lock(),
                outcome.reason,
                denied && !continued,
            ))?;
        }
    }
    if input_failed {
        if let Some(stream) = &renderer.opencode {
            progress(stream.fail(&mut io::stdout().lock(), "unknown", mcp_input::MESSAGE))?;
        }
        eprintln!("error: {}", mcp_input::MESSAGE);
        return Ok(EXIT_ERROR);
    }
    if let Some(message) = timeout {
        eprintln!("{message}");
        return Ok(124);
    }
    if terminated && code == runtime::EXIT_CANCELLED {
        return Ok(143);
    }
    if code == EXIT_PERMISSION_DENIED {
        if continued {
            eprintln!("warning: permission denied. The action stayed blocked. Exiting 0 for the completed reply (--on-denial continue).");
            return Ok(EXIT_SUCCESS);
        }
        if auto_approve {
            eprintln!("error: permission denied. An explicit deny rule or a required approval blocked the action despite --yes.");
        } else {
            eprintln!(
                "error: permission denied. Review permissions interactively. --yes only approves eligible requests and respects explicit deny rules."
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
    // The same task owns both the status and all stream output. A fixed
    // deadline keeps invisible events from endlessly postponing feedback.
    let mut next_frame = tokio::time::Instant::now() + std::time::Duration::from_millis(750);
    loop {
        // Wait for a wakeup only when idle. Synchronous bursts such as a
        // maximal tool batch must not spend one Tokio poll budget per event.
        let received = tokio::select! {
            biased;
            _ = notified.as_mut() => break,
            received = receiver.recv() => received,
            () = async { tokio::time::sleep_until(next_frame).await }, if renderer.waiting.is_some() => {
                if renderer.waiting.as_mut().is_some_and(|line| !line.tick()) {
                    renderer.waiting = None;
                }
                next_frame = tokio::time::Instant::now() + progress::INTERVAL;
                continue;
            }
        };
        match received {
            Ok(event) => {
                if renderer.handle_for_turn(&event, parent_session_id)? {
                    return Ok(());
                }
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => renderer.lagged(skipped)?,
            Err(broadcast::error::RecvError::Closed) => return Ok(()),
        }
        match drain_turn_events(receiver, renderer, parent_session_id)? {
            Drained::Finished => return Ok(()),
            Drained::Batch => tokio::task::yield_now().await,
            Drained::Empty => {}
        }
    }
    // Some startup failures have no TurnFinished. Limit the drain to the
    // backlog at completion so a busy background task cannot keep us alive.
    for _ in 0..receiver.len().div_ceil(RENDER_BATCH) {
        match drain_turn_events(receiver, renderer, parent_session_id)? {
            Drained::Empty | Drained::Finished => break,
            Drained::Batch => tokio::task::yield_now().await,
        }
    }
    Ok(())
}

const RENDER_BATCH: usize = 256;

enum Drained {
    Finished,
    Empty,
    Batch,
}

fn drain_turn_events(
    receiver: &mut broadcast::Receiver<AgentEvent>,
    renderer: &mut EventRenderer,
    parent_session_id: Uuid,
) -> io::Result<Drained> {
    for _ in 0..RENDER_BATCH {
        match receiver.try_recv() {
            Ok(event) => {
                if renderer.handle_for_turn(&event, parent_session_id)? {
                    return Ok(Drained::Finished);
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(skipped)) => renderer.lagged(skipped)?,
            Err(broadcast::error::TryRecvError::Empty) => return Ok(Drained::Empty),
            Err(broadcast::error::TryRecvError::Closed) => return Ok(Drained::Finished),
        }
    }
    Ok(Drained::Batch)
}

/// A reader such as head may close stdout early. Continue draining the
/// run so cancellation, recorded usage and any requested file are intact.
#[derive(Default)]
struct TextStream {
    closed: bool,
}

impl TextStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send(|out| out.write_all(bytes))
    }

    fn send(
        &mut self,
        emit: impl FnOnce(&mut io::StdoutLock<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let mut out = io::stdout().lock();
        match emit(&mut out).and_then(|()| out.flush()) {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                self.closed = true;
                Ok(())
            }
            result => result,
        }
    }
}

/// A run may contain many tiny reasoning deltas. Keep only the current
/// block's line state and a shared display budget, never a copy of its text.
#[derive(Default)]
struct ReasoningOutput {
    message: Option<Uuid>,
    line_open: bool,
    used: usize,
    truncated: bool,
}

impl ReasoningOutput {
    const LIMIT: usize = 64 * 1024;

    fn close(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.line_open {
            writeln!(out)?;
            self.used += 1;
            self.line_open = false;
        }
        self.message = None;
        Ok(())
    }

    fn write(&mut self, out: &mut impl Write, message: Uuid, delta: &str) -> io::Result<()> {
        if self.truncated {
            return Ok(());
        }
        let text = display::prose(delta);
        if text.is_empty() {
            return Ok(());
        }
        let label = if self.message == Some(message) {
            ""
        } else {
            self.close(out)?;
            "Thinking: "
        };
        let room = Self::LIMIT.saturating_sub(self.used + label.len());
        let end = text.floor_char_boundary(room.min(text.len()));
        if end != 0 {
            out.write_all(label.as_bytes())?;
            out.write_all(&text.as_bytes()[..end])?;
            self.used += label.len() + end;
            self.message = Some(message);
            self.line_open = !text[..end].ends_with('\n');
        }
        if end < text.len() {
            self.close(out)?;
            self.truncated = true;
            writeln!(out, "Reasoning display truncated at 64 KiB.")?;
        }
        out.flush()
    }
}

/// TurnOutcome counts attempts by the parent. Usage includes worker steps
/// on the same bus, so their receipts cannot close a gap in the parent turn.
#[derive(Default)]
struct RunCoverage {
    additional: AuxiliaryTotals,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    parent_receipts: u64,
    workers: bool,
    unpriced: bool,
    missing_tokens: bool,
    lagged: bool,
}

/// Renders agent events as a human-readable stream or JSON lines.
struct EventRenderer {
    json: bool,
    opencode: Option<opencode_json::Stream>,
    thinking: bool,
    reasoning: ReasoningOutput,
    tool_names: Option<TaskTextCheck>,
    waiting: Option<progress::Line>,
    hold_answer: bool,
    text: Option<TextStream>,
    transcript: Option<Box<transcript::Stream>>,
    streamed_text: bool,
    text_ends_with_newline: bool,
    input_tokens: u64,
    output_tokens: u64,
    coverage: RunCoverage,
    cost_usd: f64,
}

impl EventRenderer {
    fn new(json: bool) -> Self {
        Self {
            json,
            opencode: None,
            thinking: false,
            reasoning: ReasoningOutput::default(),
            tool_names: None,
            waiting: None,
            hold_answer: false,
            text: None,
            transcript: None,
            streamed_text: false,
            text_ends_with_newline: false,
            input_tokens: 0,
            output_tokens: 0,
            coverage: RunCoverage::default(),
            cost_usd: 0.0,
        }
    }

    fn configure_reply(&mut self, format: Option<RunFormat>, schema: bool) {
        // Final stdout is sourced from the validated parent outcome. Lost
        // progress affects the usage estimate, not the answer's integrity.
        self.hold_answer = schema || format == Some(RunFormat::Final);
        if matches!(format, Some(RunFormat::Text | RunFormat::Transcript)) {
            self.text = Some(TextStream::default());
        }
        if format == Some(RunFormat::Transcript) {
            self.transcript = Some(Box::new(transcript::Stream::new(self.thinking)));
        }
    }

    fn lagged(&mut self, skipped: u64) -> io::Result<()> {
        self.waiting = None;
        if let Some(stream) = &mut self.opencode {
            return stream.incomplete(&mut io::stdout().lock());
        }
        if self.json || self.text.is_some() {
            let stream = if self.json {
                "JSON event"
            } else if self.transcript.is_some() {
                "transcript"
            } else {
                "answer"
            };
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Incomplete {stream} stream. {skipped} events were dropped."),
            ));
        }
        self.coverage.lagged = true;
        self.end_reasoning()?;
        eprintln!("warning: event stream lagged; {skipped} events were dropped");
        Ok(())
    }

    /// Subagents finish on the shared bus before their parent has emitted
    /// its tool result. Both the live stream and final drain use this boundary.
    fn handle_for_turn(&mut self, event: &AgentEvent, parent: Uuid) -> io::Result<bool> {
        if let AgentEvent::ContextEstimated {
            session_id,
            estimate,
            ..
        } = event
        {
            if *session_id != parent {
                return Ok(false);
            }
            // Native JSON retains the exact event and message id. Neither
            // compatibility JSON nor the answer stream may gain extra rows.
            if !self.json || self.opencode.is_some() {
                self.waiting = None;
                self.end_reasoning()?;
                writeln!(
                    io::stderr().lock(),
                    "{}",
                    crate::context_usage::line(*estimate)
                )?;
                return Ok(false);
            }
        }
        if let Some(stream) = &mut self.opencode {
            stream.handle(&mut io::stdout().lock(), event)?;
            return Ok(
                matches!(event, AgentEvent::TurnFinished {session_id,..} if *session_id == parent),
            );
        }
        // The shared bus also carries worker output. Keep the complete
        // machine stream, but never splice a worker's prose into an answer.
        if !self.json
            && matches!(event, AgentEvent::TextDelta {session_id,..} | AgentEvent::ReasoningDelta {session_id,..} if *session_id != parent)
        {
            return Ok(false);
        }
        self.handle(event, parent)?;
        Ok(matches!(event, AgentEvent::TurnFinished { session_id, .. } if *session_id == parent))
    }

    fn handle(&mut self, event: &AgentEvent, parent: Uuid) -> io::Result<()> {
        if self.json {
            // Exactly one compact JSON object per line; nothing else on stdout.
            let line = serde_json::to_string(event)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            let mut stdout = io::stdout().lock();
            stdout.write_all(line.as_bytes())?;
            stdout.write_all(b"\n")?;
            stdout.flush()
        } else {
            self.render_human(event, parent)
        }
    }

    fn end_reasoning(&mut self) -> io::Result<()> {
        if self.reasoning.message.is_some() {
            self.reasoning.close(&mut io::stderr().lock())?;
        }
        Ok(())
    }

    fn render_human(&mut self, event: &AgentEvent, parent: Uuid) -> io::Result<()> {
        if let (Some(stream), Some(output)) = (&mut self.transcript, &mut self.text) {
            if transcript::child_metadata(event, parent) {
                return Ok(());
            }
            if transcript::handles(event) {
                return output
                    .send(|out| stream.render(out, event, parent, self.tool_names.as_ref()));
            }
        }
        if let Some(line) = &self.waiting {
            // SessionCreated normally announces the session before the first
            // tick. Any later visible output takes ownership of the line.
            let stop = match event {
                AgentEvent::SessionCreated { .. } => line.visible(),
                AgentEvent::ReasoningDelta { .. } => self.thinking,
                AgentEvent::TextDelta { .. }
                | AgentEvent::ToolCallStarted { .. }
                | AgentEvent::ToolCallCompleted { .. }
                | AgentEvent::BackgroundWait { .. }
                | AgentEvent::ProviderRetry { .. }
                | AgentEvent::Error { .. }
                | AgentEvent::TurnFinished { .. } => true,
                _ => false,
            };
            if stop {
                self.waiting = None;
            }
        }
        if let AgentEvent::ReasoningDelta {
            message_id, delta, ..
        } = event
        {
            if self.thinking {
                self.reasoning
                    .write(&mut io::stderr().lock(), *message_id, delta)?;
            }
            return Ok(());
        }
        self.end_reasoning()?;
        match event {
            AgentEvent::SessionCreated {
                session_id,
                mode,
                model_id,
                ..
            } => {
                eprintln!(
                    "session {session_id} ({mode}, {})",
                    launch_label(model_id, self.tool_names.as_ref())
                );
            }
            AgentEvent::TextDelta { .. } if self.hold_answer => {}
            AgentEvent::TextDelta { delta, .. } => {
                let delta = display::prose(delta);
                if delta.is_empty() {
                    return Ok(());
                }
                if let Some(text) = &mut self.text {
                    text.write(delta.as_bytes())?;
                } else {
                    let mut stdout = io::stdout().lock();
                    stdout.write_all(delta.as_bytes())?;
                    stdout.flush()?;
                }
                self.streamed_text = true;
                self.text_ends_with_newline = delta.ends_with('\n');
            }
            AgentEvent::ToolCallStarted { name, .. } => {
                let shown = tool_progress::name(name, self.tool_names.as_ref());
                eprintln!("tool {shown} started");
            }
            AgentEvent::ToolCallCompleted {
                name,
                is_error,
                cancelled,
                exit_code,
                ..
            } => {
                let shown = tool_progress::name(name, self.tool_names.as_ref());
                let status = tool_progress::receipt(name, shown, *is_error, *cancelled, *exit_code);
                eprintln!("{status}");
            }
            AgentEvent::BackgroundWait {
                shell_ids,
                worker_ids,
                ..
            } => {
                if self.streamed_text && !self.text_ends_with_newline {
                    if let Some(text) = &mut self.text {
                        text.write(b"\n")?;
                    } else {
                        io::stdout().lock().write_all(b"\n")?;
                    }
                    self.text_ends_with_newline = true;
                }
                let count = shell_ids.len() + worker_ids.len();
                let plural = if count == 1 { "" } else { "s" };
                eprintln!("waiting for {count} background job{plural}");
            }
            AgentEvent::ProviderRetry {
                attempt,
                delay_ms,
                status,
                ..
            } => {
                eprintln!("{}", tui::state::retry_label(*attempt, *delay_ms, *status));
            }
            AgentEvent::StepFinished {
                session_id,
                usage,
                cost_usd,
                ..
            } => {
                if *session_id == parent {
                    self.coverage.parent_receipts = self.coverage.parent_receipts.saturating_add(1);
                } else {
                    self.coverage.workers = true;
                }
                self.input_tokens = self
                    .input_tokens
                    .saturating_add(u64::from(usage.input_tokens));
                self.output_tokens = self
                    .output_tokens
                    .saturating_add(u64::from(usage.output_tokens));
                self.coverage.cache_read_tokens = self
                    .coverage
                    .cache_read_tokens
                    .saturating_add(u64::from(usage.cache_read_tokens));
                self.coverage.cache_write_tokens = self
                    .coverage
                    .cache_write_tokens
                    .saturating_add(u64::from(usage.cache_write_tokens));
                self.coverage.missing_tokens |= *usage == opencode_core::TokenUsage::default();
                if cost_usd.is_finite() && *cost_usd > 0.0 {
                    self.cost_usd += *cost_usd;
                } else {
                    self.coverage.unpriced = true;
                }
            }
            // Fatal errors are returned from `run_turn` and printed by `run`;
            // only non-fatal warnings are rendered from the event stream here.
            AgentEvent::Error {
                message,
                fatal: false,
                ..
            } => {
                eprintln!("warning: {}", display::prose(message));
            }
            _ => {}
        }
        Ok(())
    }

    /// Keep the diagnostic or the next shell prompt off a partial answer's
    /// last line. An interrupted turn has no successful summary to print.
    fn end_answer(&mut self) -> io::Result<()> {
        if let (Some(stream), Some(output)) = (&mut self.transcript, &mut self.text) {
            return output.send(|out| stream.close(out));
        }
        self.end_reasoning()?;
        if self.streamed_text && !self.text_ends_with_newline {
            match &mut self.text {
                Some(text) => text.write(b"\n")?,
                None => io::stdout().lock().write_all(b"\n")?,
            }
            self.text_ends_with_newline = true;
        }
        Ok(())
    }

    fn finish(
        &mut self,
        outcome: &TurnOutcome,
        denied: bool,
        input_failed: bool,
    ) -> io::Result<()> {
        self.end_answer()?;
        if self.text.is_some() || self.json || self.hold_answer {
            return Ok(());
        }
        let mut stdout = io::stdout().lock();
        if self.streamed_text {
            stdout.write_all(b"\n")?;
        }
        self.summary(stdout, outcome, denied, input_failed)
    }

    fn summary(
        &self,
        mut out: impl Write,
        outcome: &TurnOutcome,
        denied: bool,
        input_failed: bool,
    ) -> io::Result<()> {
        let reason = if input_failed {
            "input required"
        } else {
            stop_reason_label(outcome.reason)
        };
        let extra = &self.coverage.additional;
        let input = self.input_tokens.saturating_add(extra.input_tokens);
        let output = self.output_tokens.saturating_add(extra.output_tokens);
        let cost = self.cost_usd + extra.cost_usd;
        let unpriced = self.coverage.unpriced || extra.unpriced;
        let incomplete = extra.incomplete
            || self.coverage.lagged
            || self.coverage.parent_receipts != u64::from(outcome.steps);
        let mut amount = if !cost.is_finite() {
            "cost unavailable".into()
        } else if cost == 0.0 {
            "cost unreported".into()
        } else {
            stats::recorded_amount(cost)
        };
        if cost.is_finite() && cost > 0.0 && (incomplete || unpriced) {
            amount.push_str(" (partial)");
        }
        if unpriced {
            amount.push_str(" | pricing unconfirmed");
        }
        if incomplete {
            amount.push_str(" | usage incomplete");
        } else if self.coverage.missing_tokens || extra.missing_tokens {
            amount.push_str(" | token counts incomplete");
        }
        if self.coverage.workers || extra.workers {
            amount.push_str(" | tokens and cost include workers");
        }
        let read = self
            .coverage
            .cache_read_tokens
            .saturating_add(extra.cache_read_tokens);
        let written = self
            .coverage
            .cache_write_tokens
            .saturating_add(extra.cache_write_tokens);
        // These are separate counters. Some adapters include cache hits
        // in input and others report only uncached input.
        if read > 0 || written > 0 {
            amount.push_str(&format!(" | cache tokens {read} read / {written} written"));
        }
        let mut link = " | includes ";
        for (count, one, many) in [
            (extra.titles, "title request", "title requests"),
            (extra.summaries, "summary", "summaries"),
            (extra.asides, "side question", "side questions"),
            (extra.goal_checks, "goal check", "goal checks"),
        ] {
            if count > 0 {
                amount.push_str(&format!(
                    "{link}{count} {}",
                    if count == 1 { one } else { many }
                ));
                link = ", ";
            }
        }
        let permission = if denied { " | permission denied" } else { "" };
        writeln!(
            out,
            "session {} | {reason} | {} steps | {} in / {} out tokens | {amount}{permission}",
            outcome.session_id, outcome.steps, input, output
        )?;
        out.flush()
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

// Only the final write to stdout may treat an early reader exit as success.
// Finish all reads and any requested file save before calling this helper.
fn write_listing<W: Write>(
    out: &mut W,
    render: impl FnOnce(&mut W) -> io::Result<()>,
) -> Result<i32, CliError> {
    match render(out).and_then(|()| out.flush()) {
        Ok(()) => Ok(EXIT_SUCCESS),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(EXIT_SUCCESS),
        Err(error) => Err(error.into()),
    }
}

fn print_listing(
    render: impl FnOnce(&mut io::StdoutLock<'_>) -> io::Result<()>,
) -> Result<i32, CliError> {
    write_listing(&mut io::stdout().lock(), render)
}

fn print_json_listing(value: &impl Serialize) -> Result<i32, CliError> {
    let json = serde_json::to_string(value)?;
    print_listing(|out| writeln!(out, "{json}"))
}

// Changes are committed before announcing their outcome. A closed
// pipe must never imply that retrying the action is safe. Keep the actual
// receipt and the underlying writer error out of the diagnostic.
fn write_mutation_receipt(
    mut out: impl Write,
    receipt: impl std::fmt::Display,
    failed: &'static str,
) -> Result<i32, CliError> {
    writeln!(out, "{receipt}")
        .and_then(|()| out.flush())
        .map_err(|_| CliError::Message(failed.into()))?;
    Ok(EXIT_SUCCESS)
}

fn print_session_ids(ids: impl Iterator<Item = Uuid>) -> Result<i32, CliError> {
    print_listing(|out| {
        for id in ids {
            writeln!(out, "{id}")?;
        }
        Ok(())
    })
}

enum SessionInventory {
    Global,
    Workspace,
    /// Only an explicit session list -n or --max-count, never --limit.
    CountedWorkspace,
    /// Defaults to this workspace. Only an explicit project selection
    /// can include another workspace in this read-only JSON query.
    OpenCode(Option<String>),
}

async fn sessions_command(
    args: SessionsArgs,
    inventory: SessionInventory,
) -> Result<i32, CliError> {
    // Decoding a stored row can include its value in the error. Keep both
    // list entry points private without masking flag or output errors.
    list_sessions(args, inventory).map_err(|error| match error {
        CliError::Storage(_) => CliError::Message(
            "Could not list saved conversations. Check local session history and try again.".into(),
        ),
        other => other,
    })
}

fn list_sessions(args: SessionsArgs, inventory: SessionInventory) -> Result<i32, CliError> {
    use opencode_storage::recall::RecallRange;

    if args.sort == Some(SessionSort::Relevance) && args.search.is_none() {
        return Err(CliError::Message(
            "--sort relevance requires --search.".into(),
        ));
    }
    let range = runtime::session_date_range(args.since.as_deref(), args.until.as_deref())
        .map_err(|err| CliError::Message(err.to_string()))?;
    let bounded = range != RecallRange::default();
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    // Let empty profiles use the same search, pagination, hints and JSON
    // renderer, without creating persistent history as a side effect.
    let repository = match session::existing_repository(&paths)? {
        Some(repository) => repository,
        None => SqliteRepository::open_in_memory()?,
    };
    // The destination controls privacy independently of whether a pager can
    // run. A redirected input or dumb terminal can still have visible stdout.
    let terminal = io::stdout().is_terminal();
    let workspace_only = !matches!(inventory, SessionInventory::Global);
    let archive = (args.archived || workspace_only).then_some(args.archived);
    let mut sessions = if args.search.is_some() && bounded {
        let workspace = archive.map(|_| normalize_path(&workspace_root));
        repository
            .search_session_rows_in_range(
                workspace.as_deref(),
                None,
                range,
                &std::sync::atomic::AtomicBool::new(false),
            )?
            .into_iter()
            .filter(|(_, state)| archive.is_none_or(|wanted| state.unwrap_or(false) == wanted))
            .map(|(row, _)| row)
            .collect()
    } else if let Some(wanted) = archive {
        let archives = repository.session_archives()?;
        let mut rows = match &inventory {
            SessionInventory::OpenCode(Some(id)) if id == "all" => repository.list_sessions()?,
            SessionInventory::OpenCode(Some(id)) if id != "current" => {
                repository.list_sessions_for_project_hash(id)?
            }
            _ => repository.list_sessions_for_workspace(&normalize_path(&workspace_root), None)?,
        };
        rows.retain(|row| {
            row.parent_id.is_none() && archives.get(&row.id).copied().unwrap_or(false) == wanted
        });
        rows
    } else {
        repository.list_sessions()?
    };

    if let Some(query) = args.search.as_deref() {
        let normalized = search::normalize_query(query);
        let offset = args.search_offset.unwrap_or_default();
        let match_offset = args.match_offset.unwrap_or_default();
        // Check complete borrowed fields before shortening a preview. Keep
        // machine output and redirected tables independent of local credentials.
        let check = (terminal && !args.json && !args.ids).then(|| session_pager::row_check(&paths));
        let preview_allowed = check.as_ref().map(|f| f as &dyn Fn(&str) -> bool);
        let page = search::search_sessions_scoped(
            &repository,
            &sessions,
            query,
            args.limit,
            search::Filters {
                archived: archive,
                range,
                sort: args.sort.unwrap_or(SessionSort::Relevance),
                preview_allowed,
                offset,
                match_offset,
                defer_partial: true,
            },
        )
        .map_err(CliError::Message)?;
        let short = normalized.chars().count() < search::SEARCH_MIN_QUERY_CHARS;
        if !short {
            search_notes(&page, archive, offset, match_offset);
        }
        if args.ids {
            if short {
                return Err(CliError::Message(
                    "Search needs at least 2 characters.".into(),
                ));
            }
            return print_session_ids(page.hits.iter().map(|hit| hit.session.id));
        }
        if args.json {
            return print_json_listing(&page.hits);
        }
        if short {
            return print_listing(|out| writeln!(out, "Search needs at least 2 characters."));
        }
        if page.hits.is_empty() {
            if page.matching_sessions > 0 {
                return print_listing(|out| {
                    writeln!(out, "No more matches at this --match-offset.")
                });
            }
            if offset > 0 || page.next_offset.is_some() || page.transcript_limit.is_some() {
                return print_listing(|out| writeln!(out, "No matches in this search batch."));
            }
            if let Some(allowed) = preview_allowed {
                if !allowed(query) || !allowed(&normalized) {
                    return print_listing(|out| writeln!(out, "No sessions matched this search."));
                }
            }
            return print_listing(|out| {
                writeln!(
                    out,
                    "No sessions matched `{}`.",
                    display::label(&normalized)
                )
            });
        }
        let paged = session_pager::enabled(&args);
        let table = format_search_hits(&page.hits, args.full, preview_allowed);
        if paged {
            drop(repository);
            return session_pager::show(&paths, table.lines().map(str::to_owned));
        }
        return print_listing(|out| out.write_all(table.as_bytes()));
    }

    sessions.retain(|session| range.contains(session.updated_at));
    let had_sessions = !sessions.is_empty();
    let sessions: Vec<SessionRecord> = match args.limit {
        Some(limit) => sessions
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect(),
        None => sessions,
    };
    if args.ids {
        return print_session_ids(sessions.iter().map(|session| session.id));
    }
    if let SessionInventory::OpenCode(project) = &inventory {
        let json = session::opencode_summaries(&sessions, project.is_some())?;
        return print_listing(|out| writeln!(out, "{json}"));
    }
    if args.json {
        return print_json_listing(&sessions);
    }
    if sessions.is_empty() {
        return print_listing(|out| {
            if had_sessions {
                writeln!(
                    out,
                    "No sessions shown (--limit {}).",
                    args.limit.unwrap_or_default()
                )
            } else if bounded {
                writeln!(out, "No sessions were updated in this date range.")
            } else if args.archived {
                writeln!(out, "No archived sessions in this workspace.")
            } else {
                writeln!(
                    out,
                    "No sessions yet. Run `opencode-rs run \"<prompt>\"` to create one."
                )
            }
        });
    }
    if !matches!(inventory, SessionInventory::CountedWorkspace) && session_pager::enabled(&args) {
        drop(repository);
        return session_pager::show(
            &paths,
            sessions.iter().map(|s| session_pager::row(s, args.full)),
        );
    }
    let table = format_sessions_table(&sessions, args.full, terminal.then_some(&paths));
    print_listing(|out| out.write_all(table.as_bytes()))
}

// Keep hints separate from the results, including when stdout is a JSON array.
// Never echo the query, a transcript, or an identifying path on stderr.
fn search_notes(
    page: &search::SearchPage,
    archived: Option<bool>,
    offset: usize,
    match_offset: usize,
) {
    let scope = match archived {
        Some(true) => "archived chats in this workspace",
        Some(false) => "active chats in this workspace",
        None => "chats across projects",
    };
    let mut err = io::stderr().lock();
    if offset > 0 && page.scanned == 0 {
        let _ = writeln!(
            err,
            "No more {scope} at this offset. Try a smaller --search-offset."
        );
        return;
    }
    match page.transcript_limit {
        Some(search::TranscriptLimit::Deferred) => {
            let _ = writeln!(err, "Transcript search limit reached. The next batch will search the unfinished chat from the start.");
        }
        Some(search::TranscriptLimit::Partial) => {
            let _ = writeln!(err, "Transcript search limit reached. The last chat may be incomplete. Narrow the dates with --since or --until.");
        }
        None => {}
    }
    let shown_through = match_offset.saturating_add(page.hits.len());
    if shown_through < page.matching_sessions {
        let _ = writeln!(
            err,
            "For more matches in this batch, repeat the search with --search-offset {offset} --match-offset {shown_through}."
        );
    } else if page.hits.is_empty() && page.matching_sessions > 0 {
        let _ = writeln!(
            err,
            "Try a smaller --match-offset to see earlier matches in this batch."
        );
    }
    if let Some(next) = page.next_offset {
        let reset = if match_offset > 0 {
            " and omit --match-offset"
        } else {
            ""
        };
        let _ = writeln!(
            err,
            "Searched {} of the {scope}. Showing {} of {} matching chats in this batch. For older chats, repeat the search with --search-offset {next}{reset}.",
            page.scanned, page.hits.len(), page.matching_sessions
        );
    }
}

fn display_session_id(id: Uuid, full: bool) -> String {
    if full {
        id.to_string()
    } else {
        short_id(id)
    }
}

fn format_sessions_table(
    sessions: &[SessionRecord],
    full: bool,
    protected: Option<&ConfigPaths>,
) -> String {
    let check = protected.map(session_pager::row_check);
    let headers = ["ID", "MODE", "MODEL", "UPDATED", "TITLE"];
    let rows: Vec<Vec<String>> = sessions
        .iter()
        .map(|session| {
            // Apply the same check as the pager before sizing any columns.
            // A hidden row must reveal neither its ID nor its model width.
            if check.as_ref().is_some_and(|allowed| {
                !allowed(&session_pager::row(session, full)) || !allowed(&session.title)
            }) {
                return vec![session_pager::PRIVATE_ROW.to_owned()];
            }
            vec![
                display_session_id(session.id, full),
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
fn format_search_hits(
    hits: &[search::SessionSearchHit],
    full: bool,
    check: Option<&dyn Fn(&str) -> bool>,
) -> String {
    let mut output = String::new();
    let mut line = |text: String| {
        if check.is_none_or(|safe| safe(&text)) {
            output.push_str(&display::label(&text));
        } else {
            output.push_str(session_pager::PRIVATE_ROW);
        }
        output.push('\n');
    };
    for (index, hit) in hits.iter().enumerate() {
        if index > 0 {
            line(String::new());
        }
        let title = if hit.session.title.trim().is_empty() {
            "(untitled)"
        } else {
            &hit.session.title
        };
        line(format!(
            "{}  {}",
            display_session_id(hit.session.id, full),
            title
        ));
        line(format!(
            "  {} · {} · {} match{} ({} title, {} message, {} tool) · {}",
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
            if snippet.text.is_empty() {
                line(session_pager::PRIVATE_ROW.to_owned());
            } else {
                line(format!("  [{}] {}", snippet.source.as_str(), snippet.text));
            }
        }
    }
    output
}

fn short_id(id: Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

/// Format Unix epoch milliseconds as `YYYY-MM-DD HH:MM:SSZ` (UTC).
pub(crate) fn format_utc_millis(millis: i64) -> String {
    format!("{}Z", opencode_core::agent::utc_timestamp(millis))
}

// ---------------------------------------------------------------------------
// `undo` / `redo`
// ---------------------------------------------------------------------------

/// Both renderings describe the one operation already committed to disk.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum HistoryAction {
    Undo,
    Redo,
}

#[derive(Serialize)]
struct HistoryReceipt<'a> {
    action: HistoryAction,
    session_id: Uuid,
    snapshot_id: Uuid,
    restored_files: &'a [String],
    undo_available: usize,
    redo_available: usize,
}

impl std::fmt::Display for HistoryReceipt<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let verb = match self.action {
            HistoryAction::Undo => "Restored",
            HistoryAction::Redo => "Redid",
        };
        write!(
            out,
            "{verb} snapshot {} for session {}:",
            short_id(self.snapshot_id),
            short_id(self.session_id)
        )?;
        if self.restored_files.is_empty() {
            write!(out, "\n  (the snapshot recorded no files)")?;
        }
        for file in self.restored_files {
            write!(out, "\n  {}", display::label(file))?;
        }
        Ok(())
    }
}

async fn undo_command(args: UndoArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let outcome = history::undo(&workspace_root, args.session).await?;
    print_history_outcome(HistoryAction::Undo, &outcome, args.json)
}

async fn redo_command(args: UndoArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let outcome = history::redo(&workspace_root, args.session).await?;
    print_history_outcome(HistoryAction::Redo, &outcome, args.json)
}

fn print_history_outcome(
    action: HistoryAction,
    outcome: &history::HistoryOutcome,
    json: bool,
) -> Result<i32, CliError> {
    let failed = match action {
        HistoryAction::Undo => {
            "Undo was applied but printing failed. Check the workspace before retrying."
        }
        HistoryAction::Redo => {
            "Redo was applied but printing failed. Check the workspace before retrying."
        }
    };
    let receipt = HistoryReceipt {
        action,
        session_id: outcome.session_id,
        snapshot_id: outcome.snapshot_id,
        restored_files: &outcome.restored_files,
        undo_available: outcome.undo_available,
        redo_available: outcome.redo_available,
    };
    if json {
        let json = serde_json::to_string(&receipt).map_err(|_| CliError::Message(failed.into()))?;
        return write_mutation_receipt(io::stdout().lock(), json, failed);
    }
    write_mutation_receipt(io::stdout().lock(), receipt, failed)
}

// ---------------------------------------------------------------------------
// `models`
// ---------------------------------------------------------------------------

async fn models_command(args: ModelsArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let mut catalog = catalog_for(&paths)?;
    if args.available || args.add.is_some() {
        return public_models::run(&paths, &catalog, &args).await;
    }
    if let Some(format) = args.discover {
        return discovery::preview(&paths, &catalog, &args, format).await;
    }
    if let Some(provider) = args.provider.as_deref() {
        if catalog.provider(provider).is_none() {
            return Err(CliError::Message(format!(
                "Unknown catalog provider `{provider}`."
            )));
        }
        if !args.ids {
            catalog.providers.retain(|p| p.id == provider);
            catalog.models.retain(|model| model.provider == provider);
        }
    }
    if args.ids {
        let mut names = Vec::new();
        let mut omitted = 0usize;
        for choice in runtime::model_choice::reusable_ids(&catalog, args.provider.as_deref()) {
            // Display filtering must not transform an ID into another route.
            if let Some(name) = choice
                .filter(|s| !s.starts_with('-') && s.trim() == s && display::label(s) == s.as_str())
            {
                names.push(name);
            } else {
                omitted += 1;
            }
        }
        if omitted > 0 {
            let noun = if omitted == 1 { "entry" } else { "entries" };
            let _ = writeln!(
                io::stderr().lock(),
                "Skipped {omitted} model {noun} without a unique, printable --model choice."
            );
        }
        runtime::model_choice::sort_selectors(&mut names);
        return print_listing(|out| {
            for name in names {
                writeln!(out, "{name}")?;
            }
            Ok(())
        });
    }
    let config = load_config(&paths)?;
    let default_model = config
        .model_id_for_mode(AgentMode::Build)
        .filter(|id| args.provider.is_none() || catalog.model(id).is_some());
    if args.json {
        let payload = ModelsJson {
            default_model,
            models: catalog
                .models
                .iter()
                .map(|model| ModelJson {
                    is_default: default_model == Some(model.id.as_str()),
                    pricing_unknown: !opencode_integrations::config::model_pricing_known(
                        &catalog, model,
                    ),
                    model,
                })
                .collect(),
            providers: &catalog.providers,
        };
        return print_json_listing(&payload);
    }
    let width = stats::layout::columns();
    print_listing(|out| write_models_table(out, width, &catalog, default_model))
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
/// `context_window`, optional `max_input`, `max_output`, `supports_thinking`, `supports_caching`,
/// `input_cost_per_mtok`, `output_cost_per_mtok`) plus `is_default`.
#[derive(Debug, Serialize)]
struct ModelJson<'a> {
    #[serde(flatten)]
    model: &'a ModelSpec,
    is_default: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pricing_unknown: bool,
}

fn write_models_table(
    out: &mut impl Write,
    width: Option<usize>,
    catalog: &ModelCatalog,
    default_model: Option<&str>,
) -> io::Result<()> {
    if catalog.models.is_empty() {
        return stats::layout::line(
            out,
            width.unwrap_or(usize::MAX),
            "No models found in the model catalog.",
        );
    }
    // Keep the established layout for catalogs without tool overrides.
    let show_tools = catalog
        .models
        .iter()
        .any(|model| model.supports_tools.is_some());
    let show_input = catalog.models.iter().any(|model| model.max_input.is_some());
    let mut headers = vec!["DEFAULT", "MODEL", "PROVIDER", "CONTEXT"];
    if show_input {
        headers.push("PROMPT");
    }
    headers.push("OUTPUT");
    if show_tools {
        headers.push("TOOLS");
    }
    headers.extend(["THINKING", "CACHING", "INPUT $/MTOK", "OUTPUT $/MTOK"]);
    let rows: Vec<Vec<String>> = catalog
        .models
        .iter()
        .map(|model| {
            let known = opencode_integrations::config::model_pricing_known(catalog, model);
            let rate = |value: f64| {
                if known {
                    crate::runtime::catalog_rate(value)
                } else {
                    "unknown".to_owned()
                }
            };
            let mut row = vec![
                if default_model == Some(model.id.as_str()) {
                    "*".to_owned()
                } else {
                    String::new()
                },
                match &model.retired_replacement {
                    Some(new) => format!("{} (retired, try {new})", model.id),
                    None => model.id.clone(),
                },
                model.provider.clone(),
                model.context_window.to_string(),
            ];
            if show_input {
                row.push(if model.max_input.is_some() {
                    model.input_window().to_string()
                } else {
                    "-".to_owned()
                });
            }
            row.push(model.max_output.to_string());
            if show_tools {
                row.push(model.supports_tools.map_or("default", yes_no).to_owned());
            }
            row.extend([
                yes_no(model.supports_thinking).to_owned(),
                yes_no(model.supports_caching).to_owned(),
                rate(model.input_cost_per_mtok),
                rate(model.output_cost_per_mtok),
            ]);
            row
        })
        .collect();
    inventory::write_table(out, width, &headers, &rows)?;
    writeln!(out)?;
    let summary = match default_model {
        Some(model) if width.is_some() => {
            format!("Default for build mode: {}", display::label(model))
        }
        Some(model) => format!("Default for build mode: {model}"),
        None => "No default model configured.".to_owned(),
    };
    match width {
        Some(width) => stats::layout::wrap(out, width, "", &summary),
        None => writeln!(out, "{summary}"),
    }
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
        line.push_str(&display::label(cell));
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

fn explicit_or_latest_export(
    args: &ExportArgs,
    paths: &ConfigPaths,
    workspace_key: &str,
) -> Result<(opencode_storage::repository::ExportReader, SessionRecord), CliError> {
    use opencode_storage::repository::ExportReader;
    let Some(source) = args.session.as_ref().or(args.session_flag.as_ref()) else {
        return export_pick::latest(paths, workspace_key);
    };
    let path = session::history_path(paths)?;
    // An explicit UUID may select a worker or another project. A launch
    // name is only meaningful for a root in this workspace.
    match source {
        LaunchSession::Id(id) => ExportReader::by_id(&path, *id)
            .map_err(|_| session::history_unavailable())?
            .ok_or_else(|| CliError::Message(format!("session `{id}` was not found"))),
        LaunchSession::Named(name) => ExportReader::by_name(&path, name, workspace_key)
            .map_err(|_| session::history_unavailable())?
            .ok_or_else(|| CliError::Message("Named session not found in this workspace.".into())),
    }
}

async fn export_command(mut args: ExportArgs, mode: export_pick::Mode) -> Result<i32, CliError> {
    // Never dump the newest chat to a pipeline just because the script
    // omitted its ID. Refuse even before inspecting a file or database.
    if args.to_opencode && args.session.is_none() && args.session_flag.is_none() {
        if !export_pick::interactive() {
            return Err(CliError::Message(
                "Pass a session ID to --to-opencode in a script or choose a chat in a terminal."
                    .into(),
            ));
        }
        args.pick = true;
    }
    // Resolve the exact file before entering an interactive picker. The
    // private recording path never returns payload bytes to stdout.
    let file_target = if args.include_recordings {
        let path = args
            .output
            .as_deref()
            .filter(|_| {
                !args.sanitize
                    && (args.pick || args.session.is_some() || args.session_flag.is_some())
            })
            .ok_or_else(|| {
                CliError::Message(
                    "Use --include-recordings with a session ID or --pick and -o NEW.json.".into(),
                )
            })?;
        Some((path, transfer::OutputTarget::select_recording(path)?))
    } else if let Some(path) = args.output.as_deref() {
        Some((path, transfer::OutputTarget::select_export(path)?))
    } else {
        None
    };
    let workspace_root = runtime::current_workspace_root()?;
    let workspace_key = opencode_core::normalize_path(&workspace_root);
    let paths = runtime::config_paths(&workspace_root)?;
    if let Some((_, target)) = &file_target {
        target.outside_export_profile(&paths)?;
    }
    let (repository, session) = if args.pick {
        match export_pick::choose(&paths, &workspace_key, &args, mode)? {
            export_pick::Choice::Selected(repository, session) => (repository, session),
            export_pick::Choice::Empty if mode == export_pick::Mode::BareConsole => {
                writeln!(io::stderr().lock(), "No sessions found\nDone")?;
                return Ok(EXIT_SUCCESS);
            }
            export_pick::Choice::Empty => {
                return Err(CliError::Message(
                    "No active chats available to export in this workspace.".into(),
                ))
            }
            export_pick::Choice::Cancelled => {
                if !args.json {
                    let _ = writeln!(io::stderr().lock(), "Cancelled.");
                }
                return Ok(130);
            }
        }
    } else {
        explicit_or_latest_export(&args, &paths, &workspace_key)?
    };
    if let Some((_, target)) = file_target.as_ref().filter(|_| args.include_recordings) {
        if session.workspace_path != workspace_key {
            return Err(CliError::Message(
                "Select a chat in the current workspace to save recordings.".into(),
            ));
        }
        let (messages, bytes) = target.save(repository, &session)?;
        if args.json {
            return print_json_listing(
                &serde_json::json!({"recordings":true, "messages":messages, "bytes":bytes}),
            );
        }
        return print_listing(|out| {
            writeln!(
                out,
                "Saved the full chat including recordings ({messages} messages)."
            )
        });
    }
    let (payload, message_count) = repository.materialize(|db| {
        if args.to_opencode {
            transfer::opencode_transfer(db, &session, args.sanitize)
        } else if args.sanitize {
            transfer::export_sanitized_session_json(db, &session)
        } else {
            transfer::ordinary_session_json(db, &session)
        }
    })?;
    let Some((path, target)) = file_target else {
        return print_listing(|out| out.write_all(payload.as_bytes()));
    };
    target.write_new(payload.as_bytes())?;
    if args.to_opencode {
        if args.json {
            return print_json_listing(
                &serde_json::json!({"format":"opencode","sanitized":args.sanitize, "messages":message_count, "bytes":payload.len()}),
            );
        }
        let kind = if args.sanitize {
            "redacted"
        } else {
            "text-only"
        };
        return print_listing(|out| {
            writeln!(
                out,
                "Exported {kind} OpenCode chat ({message_count} messages)."
            )
        });
    }
    if args.sanitize {
        if args.json {
            return print_json_listing(
                &serde_json::json!({"sanitized":true, "messages":message_count, "bytes":payload.len()}),
            );
        }
        return print_listing(|out| {
            writeln!(
                out,
                "Exported sanitized summary ({message_count} messages)."
            )
        });
    }
    if args.json {
        return print_json_listing(&ExportJson {
            session_id: session.id,
            title: if args.pick {
                export_pick::label(&paths, &session.title)
            } else {
                &session.title
            },
            path: path.display().to_string(),
            messages: message_count,
            bytes: payload.len(),
        });
    }
    if args.pick {
        return print_listing(|out| {
            writeln!(
                out,
                "Exported the selected session ({message_count} messages)."
            )
        });
    }
    let title = match session.title.trim() {
        "" => "(untitled)",
        title => title,
    };
    print_listing(|out| {
        writeln!(
            out,
            "Exported session {} \"{}\" ({message_count} messages) to {}",
            session.id,
            display::label(title),
            display::label(&path.to_string_lossy())
        )
    })
}

// ---------------------------------------------------------------------------
// `import`
// ---------------------------------------------------------------------------

/// JSON result of `import --json`.
#[derive(Debug, Serialize)]
struct ImportJson<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'static str>,
    session_id: Uuid,
    title: &'a str,
    mode: &'a str,
    model_id: &'a str,
    workspace_path: &'a str,
    messages: usize,
    parts: usize,
}

async fn import_command(
    args: ImportArgs,
    format: Option<session::ImportFormat>,
) -> Result<i32, CliError> {
    let current = format == Some(session::ImportFormat::OpenCode);
    let workspace_root = match args.directory {
        Some(dir) => dir,
        None => runtime::current_workspace_root()?,
    };
    let workspace_key = opencode_core::normalize_path(&workspace_root);
    // Validate the file before opening SQLite or loading any other state, so a
    // bad import is a pure read error and never leaves a database row behind.
    let json = match transfer::read_import_file(&args.file) {
        Err(_) if current => {
            let _ = writeln!(io::stderr().lock(), "Failed to read session data");
            return Ok(EXIT_ERROR);
        }
        result => result?,
    };
    let (input, from_opencode) = if current {
        let Ok(input) = transfer::parse_current_opencode(&json) else {
            let _ = writeln!(io::stderr().lock(), "Failed to import session: Bad Request");
            return Ok(EXIT_ERROR);
        };
        (input, true)
    } else {
        transfer::parse_input(&json, args.from_opencode, args.include_media)?
    };
    let paths = runtime::config_paths(&workspace_root)?;
    let loaded = ConfigLoader::new(paths).load()?;
    let prepared = input.prepare(&workspace_key, &loaded)?;
    let path = session::history_path(&loaded.paths)?;
    let repository =
        SqliteRepository::open_history(path).map_err(|_| session::history_unavailable())?;
    let outcome = prepared.commit(&repository, current || args.skip_existing)?;
    let (result, incomplete) = match outcome {
        transfer::ImportOutcome::Skipped => {
            const FAILED: &str =
                "An identical chat already exists. Import was skipped but printing failed.";
            return if args.json {
                write_mutation_receipt(
                    io::stdout().lock(),
                    serde_json::json!({"skipped":true}),
                    FAILED,
                )
            } else {
                write_mutation_receipt(
                    io::stderr().lock(),
                    if current {
                        "Session already exists"
                    } else {
                        "Session already exists. Skipped an identical conversation in this workspace."
                    },
                    FAILED,
                )
            };
        }
        transfer::ImportOutcome::Created { result, incomplete } => (result, incomplete),
    };
    let warning = incomplete
        .then_some("Could not fully compare this conversation. Imported a fresh session.");
    if let Some(warning) = warning.filter(|_| !args.json) {
        let _ = writeln!(io::stderr().lock(), "warning: {warning}");
    }
    let receipt = if current {
        format!("Imported session: {}", result.session.id)
    } else if args.json {
        let payload = ImportJson {
            skipped: args.skip_existing.then_some(false),
            warning,
            source: from_opencode.then_some(if args.include_media {
                "opencode_media"
            } else {
                "opencode_text"
            }),
            session_id: result.session.id,
            title: &result.session.title,
            mode: result.session.mode.as_str(),
            model_id: &result.session.model_id,
            workspace_path: &result.session.workspace_path,
            messages: result.message_count,
            parts: result.part_count,
        };
        serde_json::to_string(&payload)?
    } else {
        let note = if args.include_media {
            "Imported visible OpenCode text and any embedded user images, PDFs and recordings. Links, tools, reasoning and settings were omitted.\n"
        } else if from_opencode {
            "Imported visible OpenCode conversation text only. Files, tools, reasoning and settings were omitted.\n"
        } else {
            ""
        };
        format!(
            "{note}Imported session {}\n  title: {}\n  messages: {} ({} parts)\n  mode: {} · model: {}",
            result.session.id,
            display::label(&result.session.title),
            result.message_count,
            result.part_count,
            result.session.mode.as_str(),
            result.session.model_id
        )
    };
    write_mutation_receipt(
        io::stdout().lock(),
        receipt,
        "The chat was imported but printing failed. Check session list --full before retrying.",
    )
}

// ---------------------------------------------------------------------------
// `review`
// ---------------------------------------------------------------------------

async fn review_command(args: ReviewArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;

    if args.base.is_some()
        && !matches!(
            args.source,
            CliReviewSource::Branch | CliReviewSource::Committed
        )
    {
        return Err(CliError::Message(
            "`--base` can only be used with `--source branch` or `--source committed`".to_owned(),
        ));
    }
    if args
        .base
        .as_deref()
        .is_some_and(|base| base.trim().is_empty())
    {
        return Err(CliError::Message("`--base` must not be empty".to_owned()));
    }

    let options = GitReviewOptions {
        ignore_whitespace: args.ignore_whitespace,
    };
    if args.ignore_whitespace && args.source == CliReviewSource::Session {
        return Err(CliError::Message(
            "Ignore whitespace applies only to Git reviews.".into(),
        ));
    }
    let path = args
        .path
        .as_deref()
        .map(|name| {
            opencode_storage::review::ReviewPath::parse(name).ok_or_else(|| {
                CliError::Message("Use a workspace-relative file or folder for --path.".into())
            })
        })
        .transpose()?;
    let review = match args.source {
        CliReviewSource::Uncommitted | CliReviewSource::Branch | CliReviewSource::Committed => {
            let unavailable = committed::unavailable(args.source.as_storage_source());
            tokio::task::spawn_blocking(move || {
                committed::for_cli(
                    &paths,
                    args.source.as_storage_source(),
                    args.session,
                    args.base.as_deref(),
                    options.within(path.as_ref()),
                )
            })
            .await
            .map_err(|_| CliError::Message(unavailable.into()))?
            .map_err(|message| CliError::Message(message.into()))?
        }
        CliReviewSource::Session => {
            let db_path = session::history_path(&paths)?;
            let manager = GitSnapshotManager::with_default_state_dir(workspace_root, db_path)
                .map_err(|error| {
                    clean_snapshot_error("failed to open the snapshot store", error)
                })?;
            manager.review_local_session_path(args.session, path).await
                .map_err(|error|clean_snapshot_error("failed to review session changes",error))?
                .ok_or_else(||CliError::Message(match args.session{
                    Some(id)=>format!("session `{id}` was not found"),
                    None=>"no session with a snapshot to review in this workspace: pass a session id or run a turn that edits a file".to_owned(),
                }))?
        }
    };

    if args.json {
        print_json_listing(&review)
    } else {
        let summary = format_review(&review, args.source, args.session, args.path.is_some());
        print_listing(|out| write!(out, "{}", display::prose(&summary)))
    }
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
    scoped: bool,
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
        CliReviewSource::Uncommitted | CliReviewSource::Branch | CliReviewSource::Committed => {
            let default_label = match source {
                CliReviewSource::Uncommitted => "Working tree",
                CliReviewSource::Branch => "vs base",
                CliReviewSource::Committed => "Commits vs base",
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
            if review.ignore_whitespace {
                fields.push("ignoring whitespace".into());
            }
            if let Some(session) = explicit_session {
                fields.push(format!("session {}", short_id(session)));
            }
            output.push_str(&format!(
                "Review source: {}\n",
                display::label(&fields.join(" · "))
            ));
        }
    }
    if scoped {
        output.push_str("Limited to the requested file or folder.\n");
    }
    output.push('\n');

    if review.files.is_empty() {
        if scoped {
            output.push_str("No visible changes match this path.\n");
        } else if review.totals.truncated {
            output.push_str("No changes shown within the review limits.\n");
        } else {
            output.push_str("No changes.\n");
        }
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
        if review.next_page.is_some() {
            output.push_str("Use --path <file-or-folder> to review a smaller set of changes.\n");
        }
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
        McpCommand::Add(args) => mcp_add::command(args),
        McpCommand::List(list) => mcp_list_command(list).await,
        McpCommand::Skills(args) => mcp_skills::command(args).await,
        McpCommand::Auth(auth) => mcp_auth::auth_command(auth).await,
        McpCommand::Label(args) => mcp_label::command(args),
        McpCommand::Logout(logout) => mcp_auth::logout_command(logout).await,
    }
}

async fn mcp_list_command(args: McpListArgs) -> Result<i32, CliError> {
    let paths = mcp_add::global_paths()?;
    let compact = args.short || args.progress;
    let list = mcp_timeout::report(&paths, args.progress, args.json)
        .await
        .map_err(|error| match error {
            // Config errors can quote a malformed registration before the
            // output renderer gets a chance to check the server label.
            CliError::Config(_) => CliError::Message(
                "Could not read the global MCP configuration. Check config.toml and retry.".into(),
            ),
            other => other,
        })?;
    if args.json {
        return print_json_listing(&list);
    }
    let columns = stats::layout::columns();
    if compact {
        return print_listing(|out| mcp_list::short(out, &list, columns));
    }
    if list.servers.is_empty() {
        return print_listing(|out| {
            stats::layout::line(
                out,
                columns.unwrap_or(usize::MAX),
                &format!(
                    "No MCP servers configured in the global config ({}).",
                    display::label(&paths.global_config.to_string_lossy())
                ),
            )
        });
    }
    print_listing(|out| mcp_list::render(out, &list, columns))
}

async fn agents_command(args: AgentsArgs) -> Result<i32, CliError> {
    match args.command {
        AgentsCommand::List(list) => agents_list_command(list).await,
    }
}

async fn agents_list_command(args: ListArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let (loaded, plan) = inventory::agent_inventory(&paths, inventory::AgentProjection::Full)?;
    if args.json {
        return print_json_listing(&loaded);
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
    let width = stats::layout::columns();
    print_listing(|out| {
        inventory::write_table(out, width, &headers, &rows)?;
        writeln!(out)?;
        stats::layout::line(out, width.unwrap_or(usize::MAX),
            "Built-ins: `build` (main chat), `explore` and `general` (subagent tool). `automatic` model = the selected chat model; custom agents live in `.opencode/agents/*.md` (project) and the global agents directory."
        )?;
        stats::layout::line(out, width.unwrap_or(usize::MAX), plan.guidance())
    })?;
    inventory::print_notices(&loaded.notices);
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
        return print_json_listing(&loaded);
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
    let width = stats::layout::columns();
    print_listing(|out| {
        inventory::write_table(out, width, &headers, &rows)?;
        writeln!(out)?;
        stats::layout::line(out, width.unwrap_or(usize::MAX),
            "Built-ins are TUI slash commands. Custom commands are `.opencode/commands/*.md` files (project overrides global); use `--json` for hints and prompt templates."
        )
    })?;
    inventory::print_notices(&loaded.notices);
    Ok(EXIT_SUCCESS)
}

// ---------------------------------------------------------------------------
// `doctor`
// ---------------------------------------------------------------------------

async fn doctor_command(args: DoctorArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let report = doctor::build_report(&workspace_root, &paths);
    if args.json {
        print_json_listing(&report)?;
    } else {
        print_listing(|out| write!(out, "{}", doctor::format_report(&report)))?;
    }
    Ok(if report.ok { EXIT_SUCCESS } else { EXIT_ERROR })
}

// ---------------------------------------------------------------------------
// `auth set`
// ---------------------------------------------------------------------------

async fn login_command(args: LoginArgs) -> Result<i32, CliError> {
    if args.mcp_group() {
        return Box::pin(auth::mcp_login::run(&args)).await;
    }
    if args.checks_environment() {
        return auth::login::check_environment(&args);
    }
    let method = if args.method.as_deref() == Some("browse") {
        if args.provider.is_some() || args.profile.is_some() || !args.answer.is_empty() {
            return Err(CliError::Message(
                "Omit the provider, --profile and --answer with --method browse.".into(),
            ));
        }
        if !auth::interactive() {
            return Err(CliError::Message(
                "Use --method browse in an interactive terminal.".into(),
            ));
        }
        SignIn::Browse {
            explicit: true,
            no_browser: args.no_browser,
        }
    } else if args.method.is_none()
        && args.provider.is_none()
        && args.profile.is_none()
        && args.answer.is_empty()
        && auth::interactive()
    {
        SignIn::Browse {
            explicit: false,
            no_browser: false,
        }
    } else {
        SignIn::Login {
            explicit: args.method.is_some(),
        }
    };
    let form = auth::login::Form::parse(&args)?;
    if form.is_some() && args.profile.is_some() {
        return Err(CliError::Message(
            "Choose either --profile or --answer.".into(),
        ));
    }
    auth_set(
        args.provider.as_deref(),
        args.profile.as_deref(),
        method,
        form,
    )
    .await
}

async fn auth_command(args: AuthArgs) -> Result<i32, CliError> {
    match args.command {
        AuthCommand::Export {
            provider,
            all,
            output,
            stdout,
        } => auth_backup::export(provider.as_deref(), all, output.as_deref(), stdout),
        AuthCommand::Import {
            file,
            dry_run,
            opencode,
        } => auth_backup::import(file.as_deref(), dry_run, opencode.as_deref()),
        AuthCommand::Login(args) => login_command(args).await,
        AuthCommand::Switch { provider, profile } => auth::switch_command(provider, profile),
        AuthCommand::Logout {
            provider,
            account,
            profile,
            mcp,
            require_revocation,
        } => {
            if require_revocation && mcp.is_none() {
                return Err(CliError::Message(
                    "Use --require-revocation with --mcp SERVER.".into(),
                ));
            }
            if let Some(server) = mcp {
                return mcp_auth::logout_command(McpLogoutArgs {
                    server,
                    require_revocation,
                })
                .await;
            }
            if account.is_some() && profile.is_some() {
                return Err(CliError::Message(
                    "Supply the profile name only once.".into(),
                ));
            }
            auth::logout_command(provider, account.or(profile).as_deref()).await
        }
        AuthCommand::Set { provider } => auth_set(Some(&provider), None, SignIn::Set, None).await,
        AuthCommand::List(list) => {
            let args = ListArgs {
                json: list.json || list.format == Some(AuthListFormat::Json),
            };
            if list.connected {
                auth::connected(args)
            } else {
                auth::list_command(args).await
            }
        }
        AuthCommand::Remove { provider } => auth::remove_command(&provider).await,
    }
}

enum SignIn {
    Set,
    Login { explicit: bool },
    Browse { explicit: bool, no_browser: bool },
}

async fn auth_set(
    requested: Option<&str>,
    profile: Option<&str>,
    method: SignIn,
    form: Option<auth::login::Form<'_>>,
) -> Result<i32, CliError> {
    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    let can_choose =
        interactive && io::stderr().is_terminal() && (form.is_none() || io::stdout().is_terminal());
    if requested.is_none() && !can_choose {
        return Err(CliError::Message(
            "Supply a provider ID when running without a terminal.".into(),
        ));
    }
    let workspace_root = runtime::current_workspace_root()?;
    let paths: ConfigPaths = runtime::config_paths(&workspace_root)?;
    let catalog = catalog_for(&paths)?;
    let can_check = matches!(
        method,
        SignIn::Login { explicit: false } | SignIn::Browse { .. }
    ) && profile.is_none()
        && form.is_none();
    // Check exact IDs before opening the local account store or reading
    // stdin. An environment-only route remains usable if that file is absent
    // or unreadable. Folded IDs still require the disambiguation below.
    if let Some(id) = requested {
        if let Some(spec) = auth::login::environment_provider(&catalog, id, can_check)? {
            return auth::login::report_environment(spec);
        }
    }
    let auth_store = paths.auth_store();
    let auth = auth_store.load()?;
    let preview = auth::Environment::capture(&catalog)?;
    let login = !matches!(method, SignIn::Set);
    let chosen = if let SignIn::Browse {
        explicit,
        no_browser,
    } = method
    {
        match Box::pin(auth::browse::pick(
            &catalog, &auth, &preview, explicit, no_browser, None,
        ))
        .await?
        {
            auth::browse::Pick::ProvidersOnly => None,
            auth::browse::Pick::Provider(id) => Some(id),
            auth::browse::Pick::Finished(status) => return Ok(status),
        }
    } else {
        None
    };
    let provider = auth::provider_id(
        chosen.as_deref().or(requested),
        &auth,
        Some(&catalog),
        auth::Target::Login,
        Some(&preview),
    )?;
    let provider = provider.as_str();
    // Resolve providers first (including folded ids). The shortcut never
    // reinterprets a provider profile, piped key or explicit API method as
    // permission to connect to a service.
    if matches!(method, SignIn::Login { explicit: false })
        && can_check
        && requested == Some(provider)
        && catalog.provider(provider).is_none()
        && auth::interactive()
        && !auth
            .providers
            .keys()
            .any(|id| id.trim().eq_ignore_ascii_case(provider))
    {
        if let auth::browse::Pick::Finished(status) = Box::pin(auth::browse::pick(
            &catalog,
            &auth,
            &preview,
            false,
            false,
            Some(provider),
        ))
        .await?
        {
            return Ok(status);
        }
    }
    if let Some(spec) = auth::login::environment_provider(&catalog, provider, can_check)? {
        auth::reviewed_catalog(&paths, &catalog, requested, provider, auth::Target::Login)?;
        return auth::login::report_environment(spec);
    }
    let login_label = |id: &str| preview.label(&auth, id).into_owned();
    if catalog.provider(provider).is_none() || !login && Some(provider) != requested {
        if form.is_some() {
            return Err(CliError::Message(
                "Choose a provider from the model catalog.".into(),
            ));
        }
        let available = catalog
            .providers
            .iter()
            .map(|spec| login_label(&spec.id))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CliError::Message(format!(
            "unknown provider `{}`: not present in the model catalog (available: {available})",
            login_label(requested.unwrap_or_default())
        )));
    }

    if let Some(name) = profile {
        preview.validate_login_profile(&auth, &auth_store, provider, name)?;
    }
    let expected = auth.providers.get(provider).map(|entry| entry.revision());
    let reviewed_catalog =
        || auth::reviewed_catalog(&paths, &catalog, requested, provider, auth::Target::Login);
    let reviewed_account = || {
        reviewed_catalog()?;
        let fresh = auth_store.load()?;
        if fresh.providers.get(provider).map(|entry| entry.revision()) != expected {
            return Err(CliError::Message(
                "The saved provider profile changed. Review it again.".into(),
            ));
        }
        Ok(fresh)
    };
    let overridden =
        interactive && io::stderr().is_terminal() && preview.active(&catalog, provider);
    let reviewed = form
        .map(|answers| {
            answers.profile(
                &auth_store,
                &auth,
                provider,
                &preview,
                overridden,
                reviewed_account,
            )
        })
        .transpose()?;
    let profile = reviewed.as_deref().or(profile);
    let name = login_label(provider);
    let receipt_path = preview.path_label(&auth, &auth_store);
    if requested.is_none() || reviewed.is_some() {
        let fresh = reviewed_account()?;
        if let Some(label) = profile {
            preview.validate_login_profile(&fresh, &auth_store, provider, label)?;
        }
    }
    drop(preview);
    drop(auth);
    let raw = if interactive {
        // Present the notice with the prompt, after disabling echo.
        let notice = if overridden {
            "An environment key takes precedence. The saved key will be a fallback.\r\n"
        } else {
            ""
        };
        let prompt = format!("{notice}API key for provider `{name}`: ");
        loop {
            let key = zeroize::Zeroizing::new(read_secret_input(Some(&prompt))?);
            eprintln!();
            if !login || !key.trim().is_empty() {
                break key;
            }
            eprintln!("API key required. Enter a key or press Esc to cancel.");
        }
    } else {
        read_piped_key(stdin.lock())?
    };
    let key = raw.trim();
    if key.is_empty() {
        return Err(CliError::Message(format!(
            "no API key provided for provider `{name}`: input was empty. Use a terminal or pipe one key on stdin."
        )));
    }

    if profile.is_some_and(|label| label.contains(key)) {
        return Err(CliError::Message(
            "Choose a profile name that does not contain the key.".into(),
        ));
    }
    reviewed_catalog()?;
    if let Some(profile) = profile {
        auth_store
            .save_profile_if_current(provider, profile, key, expected.as_ref())
            .map_err(auth::profile_error)?;
    } else {
        auth_store
            .save_api_key_if_current(provider, key, expected.as_ref())
            .map_err(auth::profile_error)?;
    }
    let receipt = if reviewed.is_some() {
        "Saved API key for the reviewed profile.".to_owned()
    } else if name.contains(key) || receipt_path.contains(key) {
        "Saved API key.".to_owned()
    } else {
        format!("Saved API key for provider `{name}` to {receipt_path}")
    };
    write_mutation_receipt(
        io::stdout().lock(),
        receipt,
        "The API key was saved but printing failed. Check auth list before retrying.",
    )
}

const MAX_API_KEY_BYTES: usize = 16 * 1024;
const KEY_LIMIT: &str = "API key exceeds 16384 bytes. No key saved.";

/// Read exactly one framed answer. Refuse an oversized prefix even when
/// the writer keeps its end of the pipe open. Only CRLF and LF framing
/// are excluded from the byte count.
fn read_piped_key(mut input: impl BufRead) -> Result<zeroize::Zeroizing<String>, CliError> {
    let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(MAX_API_KEY_BYTES + 1));
    loop {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        let newline = chunk.iter().position(|b| *b == b'\n');
        let count = newline.unwrap_or(chunk.len());
        if count > MAX_API_KEY_BYTES + 1 - bytes.len() {
            return Err(CliError::Message(KEY_LIMIT.into()));
        }
        bytes.extend_from_slice(&chunk[..count]);
        input.consume(count + usize::from(newline.is_some()));
        if newline.is_some() {
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            break;
        }
        if bytes.len() > MAX_API_KEY_BYTES && bytes.last() != Some(&b'\r') {
            return Err(CliError::Message(KEY_LIMIT.into()));
        }
    }
    if bytes.len() > MAX_API_KEY_BYTES {
        return Err(CliError::Message(KEY_LIMIT.into()));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| CliError::Message("API key input must be UTF-8. No key saved.".into()))?;
    Ok(zeroize::Zeroizing::new(text.to_owned()))
}

/// Draw the prompt after disabling echo. Restore the original terminal on exit.
fn read_secret_input(prompt: Option<&str>) -> Result<String, CliError> {
    read_masked_input(prompt, MAX_API_KEY_BYTES).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidInput {
            CliError::Message(KEY_LIMIT.into())
        } else {
            error.into()
        }
    })
}

#[cfg(test)]
mod event_tests {
    use super::*;

    #[test]
    fn reasoning_display_bounds_total_bytes_and_marks_truncation_once_at_a_unicode_boundary() {
        let mut output = ReasoningOutput::default();
        let mut bytes = Vec::new();
        let id = Uuid::new_v4();
        output.write(&mut bytes, id, "\x1b\u{202e}").unwrap();
        assert!(bytes.is_empty());
        output.write(&mut bytes, id, "first\n").unwrap();
        output.write(&mut bytes, id, "part").unwrap();
        let second = Uuid::new_v4();
        output.write(&mut bytes, second, "next").unwrap();
        assert_eq!(bytes, b"Thinking: first\npart\nThinking: next");
        let available = ReasoningOutput::LIMIT - bytes.len();
        output
            .write(&mut bytes, second, &"x".repeat(available - 2))
            .unwrap();
        output.write(&mut bytes, second, "🧭private").unwrap();
        output.write(&mut bytes, id, "hidden").unwrap();
        output.close(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text.matches("Thinking: ").count(), 2);
        let (shown, notice) = text.split_once("\nReasoning display truncated").unwrap();
        assert_eq!(shown.len(), ReasoningOutput::LIMIT - 2);
        assert_eq!(notice, " at 64 KiB.\n");
    }

    #[test]
    fn read_only_listings_only_absorb_broken_pipe_at_write_or_flush() {
        struct Failing {
            kind: io::ErrorKind,
            flush: bool,
        }
        impl Write for Failing {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if self.flush {
                    Ok(data.len())
                } else {
                    Err(self.kind.into())
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(self.kind.into())
            }
        }
        for flush in [false, true] {
            for kind in [
                io::ErrorKind::BrokenPipe,
                io::ErrorKind::PermissionDenied,
                io::ErrorKind::WriteZero,
                io::ErrorKind::NotConnected,
            ] {
                let result =
                    write_listing(&mut Failing { kind, flush }, |out| out.write_all(b"rows\n"));
                if kind == io::ErrorKind::BrokenPipe {
                    assert_eq!(result.unwrap(), EXIT_SUCCESS);
                } else {
                    assert!(
                        matches!(result,Err(CliError::Io(error)) if error.kind()==kind),
                        "{kind:?} flush={flush}"
                    );
                }
            }
        }
        let mut bytes = Vec::new();
        assert_eq!(
            write_listing(&mut bytes, |out| writeln!(out, "a β\nb 東京")).unwrap(),
            EXIT_SUCCESS
        );
        assert_eq!(bytes, "a β\nb 東京\n".as_bytes());
    }

    #[test]
    fn session_receipts_report_write_partial_and_flush_failures_without_replaying_or_leaking() {
        struct InterruptedReceipt {
            capacity: usize,
            bytes: Vec<u8>,
        }
        impl Write for InterruptedReceipt {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                let count = data.len().min(self.capacity - self.bytes.len());
                if count == 0 {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "private writer"));
                }
                self.bytes.extend_from_slice(&data[..count]);
                Ok(count)
            }

            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("private device"))
            }
        }

        for capacity in [0, 3, usize::MAX] {
            let mut out = InterruptedReceipt {
                capacity,
                bytes: Vec::new(),
            };
            let result =
                write_mutation_receipt(&mut out, "private title", "saved but printing failed");
            assert!(
                matches!(result, Err(CliError::Message(message)) if message == "saved but printing failed")
            );
            let expected = b"private title\n";
            assert_eq!(out.bytes, &expected[..capacity.min(expected.len())]);
        }
    }

    #[test]
    fn cli_entry_state_stays_small_on_the_default_windows_stack() {
        // Construction only. No config, network or terminal access.
        for args in [
            vec![BIN_NAME],
            vec![BIN_NAME, "mini"],
            vec![BIN_NAME, "run", "test"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            let future = run(cli);
            let bytes = std::mem::size_of_val(&future);
            assert!(bytes < 32 * 1024, "entry future uses {bytes} bytes");
        }
    }

    #[test]
    fn human_cli_does_not_stream_worker_text_or_injected_table_rows() {
        let mut renderer = EventRenderer::new(false);
        let worker = AgentEvent::TextDelta {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            delta: "worker answer".into(),
        };
        assert!(!renderer.handle_for_turn(&worker, Uuid::new_v4()).unwrap());
        assert!(!renderer.streamed_text);
        let table = render_table(&["TITLE"], &[vec!["one\nrow\u{1b}".into()]]);
        assert_eq!(table.lines().count(), 2);
        assert!(!table.contains('\u{1b}'));
    }

    fn summary_step(session_id: Uuid, tokens: u32, cost_usd: f64) -> AgentEvent {
        AgentEvent::StepFinished {
            session_id,
            message_id: Uuid::new_v4(),
            step: 1,
            model_id: "hidden-model".into(),
            usage: opencode_core::TokenUsage {
                input_tokens: tokens,
                output_tokens: tokens,
                ..Default::default()
            },
            cost_usd,
        }
    }

    fn summary_line(renderer: &EventRenderer, session_id: Uuid, steps: u32) -> String {
        let result = TurnOutcome {
            session_id,
            steps,
            reason: TurnStopReason::Completed,
            final_message_id: None,
            final_text: Some("untrusted charge $123".into()),
        };
        let mut out = Vec::new();
        renderer.summary(&mut out, &result, false, false).unwrap();
        let line = String::from_utf8(out).unwrap();
        assert!(!line.contains("hidden-model") && !line.contains("$123"));
        line
    }

    #[test]
    fn run_summary_includes_extra_requests_without_filling_a_missing_parent_step() {
        let id = Uuid::new_v4();
        let mut report = EventRenderer::new(false);
        let mut first = summary_step(id, 7, 0.125);
        if let AgentEvent::StepFinished { usage, .. } = &mut first {
            usage.cache_read_tokens = 5;
            usage.cache_write_tokens = 3;
        }
        report.handle_for_turn(&first, id).unwrap();
        report.coverage.additional = AuxiliaryTotals {
            titles: 1,
            summaries: 2,
            goal_checks: 1,
            asides: 1,
            input_tokens: 15,
            output_tokens: 3,
            cache_read_tokens: 10,
            cache_write_tokens: 4,
            cost_usd: 0.25,
            workers: true,
            ..Default::default()
        };
        let line = summary_line(&report, id, 2);
        assert!(line.contains("2 steps | 22 in / 10 out tokens | $0.375000 (partial)"));
        assert!(
            line.contains("usage incomplete") && line.contains("tokens and cost include workers")
        );
        assert!(line.contains("cache tokens 15 read / 7 written"));
        assert!(
            line.contains("includes 1 title request, 2 summaries, 1 side question, 1 goal check")
        );
        let complete = summary_line(&report, id, 1);
        assert!(!complete.contains("partial") && !complete.contains("incomplete"));
        report.coverage.additional.incomplete = true;
        assert!(summary_line(&report, id, 1).contains("usage incomplete"));
        report.coverage.additional.incomplete = false;
        report.coverage.additional.missing_tokens = true;
        report.coverage.additional.unpriced = true;
        let uncertain = summary_line(&report, id, 1);
        assert!(uncertain.contains("(partial) | pricing unconfirmed | token counts incomplete"));
    }

    #[test]
    fn opencode_cache_accounting_uses_only_the_parent_receipt() {
        let parent = Uuid::new_v4();
        let mut stream = opencode_json::Stream::new(parent, false).with_adapter("openai_compat");
        let mut out = Vec::new();
        let mut receipt = summary_step(parent, 25, 0.25);
        if let AgentEvent::StepFinished { usage, .. } = &mut receipt {
            usage.cache_read_tokens = 12;
            usage.cache_write_tokens = 3;
        }
        stream.handle(&mut out, &receipt).unwrap();
        stream
            .handle(&mut out, &summary_step(Uuid::new_v4(), 999, 99.0))
            .unwrap();
        stream
            .finish(&mut out, TurnStopReason::Completed, false)
            .unwrap();
        let rows: Vec<serde_json::Value> = serde_json::Deserializer::from_slice(&out)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["sessionID"], serde_json::json!(parent));
        assert_eq!(rows[1]["part"]["cost"], 0.25);
        assert_eq!(
            rows[1]["part"]["tokens"],
            serde_json::json!({
                "input":10, "output":25, "reasoning":0, "cache":{"read":12, "write":3}
            })
        );
    }

    #[test]
    fn run_totals_keep_wide_counts_and_workers_cannot_hide_a_missing_parent_receipt() {
        let parent = Uuid::new_v4();
        let mut report = EventRenderer::new(false);
        for id in [parent, Uuid::new_v4()] {
            report
                .handle_for_turn(&summary_step(id, u32::MAX, 0.125), parent)
                .unwrap();
        }
        let complete = summary_line(&report, parent, 1);
        assert_eq!(
            complete,
            format!(
                "session {parent} | completed | 1 steps | 8589934590 in / 8589934590 out tokens \
                 | $0.250000 | tokens and cost include workers\n"
            )
        );
        let missing = summary_line(&report, parent, 2);
        assert!(missing.contains("$0.250000 (partial) | usage incomplete"));
        assert!(missing.contains("tokens and cost include workers"));

        report.lagged(1).unwrap();
        let lagged = summary_line(&report, parent, 1);
        assert!(lagged.contains("$0.250000 (partial) | usage incomplete"));
        assert!(lagged.contains("tokens and cost include workers"));
    }

    #[test]
    fn run_totals_preserve_known_spend_without_implying_free_or_infinite_usage() {
        let parent = Uuid::new_v4();
        let mut report = EventRenderer::new(false);
        for invalid in [0.0, -1.0, f64::INFINITY, f64::NAN] {
            report
                .handle_for_turn(&summary_step(parent, 3, invalid), parent)
                .unwrap();
        }
        let unknown = summary_line(&report, parent, 4);
        assert!(
            unknown.ends_with("12 in / 12 out tokens | cost unreported | pricing unconfirmed\n")
        );
        report
            .handle_for_turn(&summary_step(parent, 0, 1e-9), parent)
            .unwrap();
        let partial = summary_line(&report, parent, 5);
        assert!(partial
            .ends_with("<$0.000001 (partial) | pricing unconfirmed | token counts incomplete\n"));
        for _ in 0..2 {
            report
                .handle_for_turn(&summary_step(parent, 7, f64::MAX), parent)
                .unwrap();
        }
        let overflow = summary_line(&report, parent, 7);
        assert!(overflow.contains("cost unavailable"));
        assert!(!overflow.contains("$inf") && !overflow.contains("NaN"));
    }

    #[tokio::test]
    async fn bounded_turn_drain_yields_and_preserves_every_receipt_once() {
        let parent = Uuid::new_v4();
        let (tx, mut rx) = broadcast::channel(RENDER_BATCH * 4);
        let step = AgentEvent::StepFinished {
            session_id: parent,
            message_id: Uuid::new_v4(),
            step: 1,
            model_id: "fixture".into(),
            usage: opencode_core::TokenUsage {
                input_tokens: 2,
                output_tokens: 1,
                ..Default::default()
            },
            cost_usd: 0.125,
        };
        let total = 3 * RENDER_BATCH + 7;
        for _ in 0..total {
            tx.send(step.clone()).unwrap();
        }
        for session_id in [Uuid::new_v4(), parent] {
            tx.send(AgentEvent::TurnFinished {
                session_id,
                steps: 1,
                reason: TurnStopReason::Completed,
            })
            .unwrap();
        }
        tx.send(step.clone()).unwrap();
        let mut renderer = EventRenderer::new(false);
        assert!(matches!(
            drain_turn_events(&mut rx, &mut renderer, parent).unwrap(),
            Drained::Batch
        ));
        assert_eq!(renderer.output_tokens as usize, RENDER_BATCH);
        let done = Arc::new(Notify::new());
        done.notify_one();
        render_events(&mut rx, &mut renderer, done, parent)
            .await
            .unwrap();
        assert_eq!(renderer.input_tokens as usize, 2 * total);
        assert_eq!(renderer.output_tokens as usize, total);
        assert_eq!(renderer.cost_usd, total as f64 * 0.125);
        assert_eq!(rx.try_recv().unwrap(), step);
    }

    #[tokio::test]
    async fn final_retry_reconciles_dropped_events_with_the_completed_parent_answer() {
        use opencode_core::{Message, Role};
        use opencode_storage::repository::NewSession;

        let db = SqliteRepository::open_in_memory().unwrap();
        let session_id = db
            .create_session(&NewSession::new("here", "model"))
            .unwrap()
            .id;
        let row = Message::text(session_id, Role::Assistant, "Recovered.", 42);
        db.append_message(&row).unwrap();
        for done in [false, true] {
            let mut renderer = EventRenderer::new(false);
            renderer.configure_reply(Some(RunFormat::Final), false);
            assert!(renderer.hold_answer && renderer.text.is_none());
            let failed = Uuid::new_v4();
            let delta = |message_id, text: &str| AgentEvent::TextDelta {
                session_id,
                message_id,
                delta: text.into(),
            };
            renderer
                .handle_for_turn(&delta(failed, "Partial "), session_id)
                .unwrap();
            let (tx, mut rx) = broadcast::channel(2);
            for event in [
                delta(failed, "dra"),
                AgentEvent::Error {
                    session_id: Some(session_id),
                    message: "Retrying interrupted text once".into(),
                    fatal: false,
                },
                delta(row.id, "covered."),
                AgentEvent::TurnFinished {
                    session_id,
                    steps: 2,
                    reason: TurnStopReason::Completed,
                },
            ] {
                tx.send(event).unwrap();
            }
            let notify = Arc::new(Notify::new());
            if done {
                notify.notify_one();
            }
            render_events(&mut rx, &mut renderer, notify, session_id)
                .await
                .unwrap();
            assert!(renderer.coverage.lagged);
            assert!(!renderer.streamed_text);
            assert!(summary_line(&renderer, session_id, 2).contains("usage incomplete"));
            let mut outcome = TurnOutcome {
                session_id,
                steps: 2,
                reason: TurnStopReason::Completed,
                final_message_id: Some(row.id),
                final_text: Some("Recovered.".into()),
            };
            renderer.finish(&outcome, false, false).unwrap();
            assert_eq!(
                final_output::completed_answer(&db, &outcome).unwrap(),
                "Recovered."
            );
            outcome.final_message_id = Some(failed);
            assert!(final_output::completed_answer(&db, &outcome).is_err());
        }
    }

    #[tokio::test]
    async fn machine_stream_loss_is_an_error_before_reporting_a_completed_turn() {
        let session_id = Uuid::new_v4();
        for done in [false, true] {
            let (tx, mut rx) = broadcast::channel(1);
            let finished = AgentEvent::TurnFinished {
                session_id,
                steps: 1,
                reason: TurnStopReason::Completed,
            };
            for _ in 0..2 {
                tx.send(finished.clone()).unwrap();
            }
            let notify = Arc::new(Notify::new());
            if done {
                notify.notify_one();
            }
            let error = render_events(&mut rx, &mut EventRenderer::new(true), notify, session_id)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("Incomplete JSON event stream"));
            assert_eq!(rx.try_recv().unwrap(), finished);
        }
        assert!(EventRenderer::new(false).lagged(1).is_ok());
        let mut answer = EventRenderer::new(false);
        answer.text = Some(TextStream::default());
        let error = answer.lagged(1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("Incomplete answer stream"));
    }

    #[test]
    fn draining_buffered_child_finish_keeps_parent_usage_and_stops_at_parent_finish() {
        let parent = Uuid::new_v4();
        let (tx, mut rx) = broadcast::channel(8);
        let finished = |session_id| AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason: TurnStopReason::Completed,
        };
        let step = AgentEvent::StepFinished {
            session_id: parent,
            message_id: Uuid::new_v4(),
            step: 2,
            model_id: "mock".into(),
            usage: opencode_core::TokenUsage {
                input_tokens: 12,
                output_tokens: 4,
                ..Default::default()
            },
            cost_usd: 0.25,
        };
        for event in [
            finished(Uuid::new_v4()),
            step.clone(),
            finished(parent),
            step.clone(),
        ] {
            tx.send(event).unwrap();
        }
        let mut renderer = EventRenderer::new(false);
        drain_turn_events(&mut rx, &mut renderer, parent).unwrap();
        assert_eq!((renderer.input_tokens, renderer.output_tokens), (12, 4));
        assert_eq!(renderer.cost_usd, 0.25);
        assert_eq!(rx.try_recv().unwrap(), step);
    }
}
