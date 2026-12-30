//! Interactive Ratatui workbench for `opencode-rs`.
//!
//! This module is the entry point for the interactive TUI and the parent of its
//! implementation submodules:
//!
//! * [`state`] — terminal-free [`state::AppState`]: transcript entries, tool
//!   cards, token/cost totals, composer, overlays, permission modal and the
//!   [`AgentEvent`](opencode_core::event::AgentEvent) reducer;
//! * [`input`] — pure key/mouse handling returning [`state::Effect`]s plus the
//!   documented keymap ([`input::KEY_BINDINGS`]);
//! * [`markdown`] — safe Markdown, `syntect` code highlighting, colored
//!   unified diffs and width-aware wrapping;
//! * [`render`] — the Ratatui layout: status rail, scrollable transcript,
//!   collapsible tool cards, multi-line composer, footer hints, completion
//!   popups, permission modal and pickers;
//! * [`terminal`] — raw mode / alternate screen / mouse capture lifecycle with
//!   a panic hook and an idempotent RAII [`terminal::TerminalGuard`];
//! * [`completions`] — slash-command registry, `@file` fuzzy matcher and
//!   `.gitignore`-aware workspace file listing;
//! * [`theme`] — the original "copper tide" palette;
//! * [`sessions`] — T117 helpers behind the `/sessions` manager overlay:
//!   filter/ranking, inline title validation and editing, cascade subtree
//!   calculation and relative updated-at labels;
//! * `app` — the async event loop executing effects against the shared
//!   [`crate::runtime::Runtime`].
//!
//! # Runtime seam
//!
//! 1. [`TuiOptions::runtime_options`] builds [`RuntimeOptions`] with
//!    `PermissionMode::Interactive` by default (same workspace/mode/model, optional
//!    explicit config paths and snapshot state root for tests/embeds).
//! 2. `Runtime::build` wires providers, tools, permissions, SQLite, snapshots,
//!    LSP and MCP. Failed servers produce a single private status hint.
//!    The explicit MCP status view has details, including disabled servers.
//! 3. The event receiver subscribes to `runtime.events` **before**
//!    `create_session`, then the host listens to crossterm input, runtime
//!    events and background turn/compaction results in one Tokio `select!`.
//! 4. Prompts run in `runner.run_turn(prompt)` on a background task; streamed
//!    deltas, tool cards, `StepFinished` usage/cost and permission prompts are
//!    folded into [`state::AppState`]. Permission modals answer through
//!    `runtime.permission_engine.respond(id, decision)`.
//! 5. Turn outcomes map to exit codes with
//!    [`crate::runtime::exit_code_for`] (plus the runtime's denial tracker);
//!    `run_tui` returns the exit code derived from the last finished turn
//!    (`0` before any turn). `runtime.shutdown().await` reaps MCP/LSP children
//!    on every exit path, and the terminal guard restores raw mode, the
//!    alternate screen, mouse capture and the cursor even on a panic.
//!
//! Tracing logs stay on the file sink installed by the CLI; the TUI never
//! writes logs to stdout.

use std::path::PathBuf;

use thiserror::Error;
use uuid::Uuid;

use opencode_core::file_tracker::FileTracker;
use opencode_core::mode::AgentMode;
use opencode_core::permission::engine::PermissionMode;
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::StorageError;

use crate::runtime::{Runtime, RuntimeError, RuntimeOptions};

pub mod completions;
pub mod input;
pub mod markdown;
pub mod render;
mod saved_search;
pub mod sessions;
pub mod state;
pub mod terminal;
mod terminal_pane;
pub mod theme;
pub mod workspace;

pub(crate) mod app;
mod aside;
mod attachments;
mod checkout;
mod clipboard;
pub(crate) mod connect_draft;
pub(crate) mod continue_draft;
mod credentials;
mod debug;
mod diagnostics;
mod display;
pub(crate) use display::{animations_enabled, mini_defaults, DEFAULT_MINI_REPLAY};
mod docs;
mod editor;
pub(crate) use editor::sensitive_line;
mod editor_context;
mod excerpt;
mod export;
mod favorites;
mod file_search;
mod find;
mod followups;
mod fork;
mod fork_picker;
pub(crate) mod global_settings;
pub use global_settings::commit_preference_change;
mod goal;
mod highlights;
mod jobs_output;
mod keymap;
mod leader;
mod lineage;
mod mcp;
mod mcp_prompt;
mod media;
mod mini;
mod models;
mod navigation;
pub(crate) mod onboarding;
mod palette;
mod paste;
mod preference_store;
pub(crate) use preference_store::read_private as read_private_preference;
mod queue;
mod sidebar;
mod stats;
mod tabs;
mod terminal_commands;
mod thumbnail;
mod todos;
mod tool_output;
mod usage;

/// Create an inert Markdown transcript of the saved user and assistant text.
/// Resolve credentials on every call so a save dialog never freezes the list
/// of protected values. Prompts containing only attachments have a generic
/// marker. No reasoning, tool or media payload is projected.
pub fn session_markdown(
    runtime: &Runtime,
    history: &opencode_storage::repository::ChatWindowHistory,
) -> Result<std::sync::Arc<str>, &'static str> {
    const PRIVATE: &str = "Could not verify saved credentials. Nothing was written.";
    if history.session.workspace_path != runtime.workspace_key {
        return Err("This session has moved. Reopen it before saving.");
    }
    let store =
        opencode_integrations::env_secrets::EnvSecretStore::from_paths(&runtime.loaded.paths);
    let values = store
        .redaction_values(&runtime.workspace_root)
        .map_err(|_| PRIVATE)?;
    let protected = editor::protected_values(&runtime.loaded, values).map_err(|_| PRIVATE)?;
    export::saved_markdown(history, &protected)
}

/// Render a bounded job tail for an explicitly authorized desktop review.
/// Only the owner's in-memory ring is used, with the same live credential
/// filtering and partial-line safeguards as the terminal job viewer.
pub fn session_job_output(
    runtime: &crate::runtime::Runtime,
    entry: &opencode_core::background_shells::ShellEntry,
) -> Result<(Vec<String>, bool), &'static str> {
    const PRIVATE: &str = "Could not verify saved credentials. Output hidden.";
    if entry.workspace_root() != runtime.workspace_root || entry.notice_claimed() {
        return Err("The background job is no longer available.");
    }
    let store =
        opencode_integrations::env_secrets::EnvSecretStore::from_paths(&runtime.loaded.paths);
    let saved = store
        .redaction_values(&runtime.workspace_root)
        .map_err(|_| PRIVATE)?;
    let guard = editor::protected_values(&runtime.loaded, saved).map_err(|_| PRIVATE)?;
    let tail = jobs_output::read(entry, &guard);
    Ok((tail.lines.to_vec(), tail.clipped))
}

/// Launch parameters for the interactive TUI.
#[derive(Debug, Clone)]
pub struct TuiOptions {
    /// Canonical workspace root the TUI operates in.
    pub workspace_root: PathBuf,
    /// Initial agent mode for new sessions.
    pub mode: AgentMode,
    /// Optional model id override (`--model`).
    pub model: Option<String>,
    /// Compact layout, with this many replayed messages (zero hides history).
    pub(crate) mini_replay: Option<usize>,
    /// Opt-in terminal retention for a single Mini session.
    pub(crate) mini_scrollback: bool,
    /// Explicit command-line permission for a Mini scrollback banner.
    pub(crate) mini_splash: bool,
    /// Launch-only permission for a resume hint after leaving a private screen.
    pub(crate) resume_hint: bool,
    /// Explicit permission for the starting chat's window title this launch.
    pub(crate) show_chat_title: bool,
    /// Show settled assistant answers without intermediate model steps.
    pub(crate) mini_quiet: bool,
    /// Explicit launch choice, never inferred from a project or a stored preference.
    pub(crate) kitty_graphics: bool,
    /// Some terminals allocate cells separately for joined emoji components.
    pub(crate) wide_emoji: Option<bool>,
    pub(crate) targets: usage::Targets,
    pub(crate) colors: theme::colors::LaunchColors,
    /// Root --auto is launch-local and is cleared when leaving this workspace.
    pub(crate) auto_approve: bool,
    /// Explicit config/auth roots (tests and embedders). `None` resolves them
    /// from the process environment.
    paths: Option<ConfigPaths>,
    /// Explicit snapshot state root (tests and embedders). `None` uses the
    /// default `${XDG_STATE_HOME:-~/.local/state}`.
    state_root: Option<PathBuf>,
}

impl TuiOptions {
    /// Start with `workspace_root`, [`AgentMode::Build`] and no model override.
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            mode: AgentMode::Build,
            model: None,
            mini_replay: None,
            mini_scrollback: false,
            mini_splash: false,
            resume_hint: false,
            show_chat_title: false,
            mini_quiet: false,
            kitty_graphics: false,
            wide_emoji: None,
            targets: Default::default(),
            colors: theme::colors::LaunchColors::detect(),
            auto_approve: false,
            paths: None,
            state_root: None,
        }
    }

    /// Set the initial agent mode.
    pub fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }

    /// Override the selected model id.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Use explicit config/auth roots instead of the process environment.
    pub fn with_paths(mut self, paths: ConfigPaths) -> Self {
        self.paths = Some(paths);
        self
    }

    /// Use an explicit snapshot state root instead of `XDG_STATE_HOME`.
    pub fn with_state_root(mut self, state_root: impl Into<PathBuf>) -> Self {
        self.state_root = Some(state_root.into());
        self
    }

    /// Ask prompts reach the UI unless the user explicitly started this
    /// workspace with `--auto`. Both modes respect explicit denials.
    pub fn runtime_options(&self) -> RuntimeOptions {
        let mut options = RuntimeOptions::new(self.workspace_root.clone())
            .with_mode(self.mode)
            .with_permission_mode(if self.auto_approve {
                PermissionMode::AutoApprove
            } else {
                PermissionMode::Interactive
            });
        if let Some(model) = &self.model {
            options = options.with_model(model.clone());
        }
        if let Some(paths) = &self.paths {
            options = options.with_paths(paths.clone());
        }
        if let Some(state_root) = &self.state_root {
            options = options.with_state_root(state_root.clone());
        }
        options
    }
}

/// Error type of the TUI entry seam.
#[derive(Debug, Error)]
pub enum TuiError {
    /// Building or driving the shared runtime failed.
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    /// Terminal I/O failed.
    #[error("TUI I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Result of one undo or redo step ([`undo_last_snapshot`] /
/// [`redo_last_snapshot`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoOutcome {
    /// Snapshot that was restored (persisted id for undo, ephemeral redo-point
    /// id for redo).
    pub snapshot_id: Uuid,
    /// Workspace-relative files recorded in the snapshot.
    pub files: Vec<String>,
    /// Persisted snapshots still available to undo.
    pub undo_available: usize,
    /// Redo points still available to redo.
    pub redo_available: usize,
}

/// Failure of [`undo_last_snapshot`] / [`redo_last_snapshot`].
#[derive(Debug, Error)]
pub enum UndoError {
    /// The session has no recorded snapshot yet.
    #[error("nothing to undo for this session yet — run a turn that edits a file first")]
    NoSnapshot,
    /// The redo stack is empty (or was invalidated by a new edit/turn).
    #[error("Nothing to redo.")]
    NoRedo,
    /// Reading the snapshot table failed.
    #[error("failed to read snapshots: {0}")]
    Storage(#[from] StorageError),
    /// Restoring the hidden-directory snapshot failed.
    #[error("failed to restore the snapshot: {0}")]
    Snapshot(#[from] opencode_core::snapshot::SnapshotError),
}

/// Restore the latest hidden-directory snapshot for `session_id` through the
/// runtime's snapshot history and clear the shared file-freshness tracker so
/// later edits must re-read restored files.
///
/// This is the exact operation bound to `Ctrl+U`, `/undo` and the undo command:
/// it never touches the workspace's own `.git` (the snapshot manager uses its
/// hidden bare directory under the state root). The pre-undo workspace state is
/// captured as an in-memory redo point (see
/// [`opencode_storage::snapshot_history`]); repeated undo at the oldest
/// snapshot re-restores it idempotently. The TUI maps the result to an inline
/// notice; tests can exercise it directly against a real [`Runtime`].
pub async fn undo_last_snapshot(
    runtime: &Runtime,
    session_id: Uuid,
) -> Result<UndoOutcome, UndoError> {
    let outcome = runtime
        .snapshot_history
        .undo(&runtime.repository, &runtime.snapshot_manager, session_id)
        .await
        .map_err(map_history_error)?;
    runtime.file_tracker.clear();
    Ok(UndoOutcome {
        snapshot_id: outcome.snapshot_id,
        files: outcome.restored_files,
        undo_available: outcome.undo_available,
        redo_available: outcome.redo_available,
    })
}

/// Redo the most recently undone snapshot for `session_id` through the
/// runtime's snapshot history and clear the shared file-freshness tracker.
///
/// This is the exact operation bound to `/redo` and `redo_snapshot`: it never
/// touches the workspace's own `.git`. The paired persisted snapshot is pushed
/// back onto the undo stack so undo → redo → undo cycles keep working. A new
/// edit/turn invalidates the redo stack, after which this returns
/// [`UndoError::NoRedo`] (`Nothing to redo.`).
pub async fn redo_last_snapshot(
    runtime: &Runtime,
    session_id: Uuid,
) -> Result<UndoOutcome, UndoError> {
    let outcome = runtime
        .snapshot_history
        .redo(&runtime.repository, &runtime.snapshot_manager, session_id)
        .await
        .map_err(map_history_error)?;
    runtime.file_tracker.clear();
    Ok(UndoOutcome {
        snapshot_id: outcome.snapshot_id,
        files: outcome.restored_files,
        undo_available: outcome.undo_available,
        redo_available: outcome.redo_available,
    })
}

fn map_history_error(error: opencode_storage::snapshot_history::SnapshotHistoryError) -> UndoError {
    use opencode_storage::snapshot_history::SnapshotHistoryError;
    match error {
        SnapshotHistoryError::NothingToUndo => UndoError::NoSnapshot,
        SnapshotHistoryError::NothingToRedo => UndoError::NoRedo,
        SnapshotHistoryError::Storage(error) => UndoError::Storage(error),
        SnapshotHistoryError::Snapshot(error) => UndoError::Snapshot(error),
    }
}

/// Entry point for the interactive terminal UI.
///
/// Installs the terminal-restoring panic hook, builds the shared runtime, opens the
/// real Crossterm-backed Ratatui terminal and runs the event loop until the
/// user quits (idle double-tap `Esc` / `Ctrl+C`).
///
/// Returns the exit code derived from the last finished turn via
/// [`crate::runtime::exit_code_for`] (`0` when no turn has finished yet).
/// Every return path — success, runtime error, terminal I/O error or panic —
/// restores raw mode, the alternate screen, mouse capture and the cursor, and
/// shuts down MCP/LSP children.
pub async fn run_tui(options: TuiOptions) -> Result<i32, TuiError> {
    terminal::install_panic_hook();
    let runtime = Runtime::build(options.runtime_options()).await?;
    let host = app::Host::new(runtime, options)?;
    let (guard, terminal) = terminal::enter_terminal()?;
    let result = host.run(terminal).await;
    drop(guard);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_options_are_interactive_and_keep_seam_fields() {
        let options = TuiOptions::new("/tmp/demo-workspace")
            .with_mode(AgentMode::Plan)
            .with_model("test-model");
        let runtime_options = options.runtime_options();
        assert_eq!(
            runtime_options.workspace_root,
            PathBuf::from("/tmp/demo-workspace")
        );
        assert_eq!(runtime_options.mode, AgentMode::Plan);
        assert_eq!(runtime_options.model.as_deref(), Some("test-model"));
        assert_eq!(runtime_options.permission_mode, PermissionMode::Interactive);
    }

    #[test]
    fn runtime_options_forward_paths_and_state_root() {
        let root = tempfile::tempdir().expect("tempdir");
        let config_home = root.path().join("config");
        let data_home = root.path().join("data");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace);
        let state_root = root.path().join("state");
        let options = TuiOptions::new(&workspace)
            .with_paths(paths.clone())
            .with_state_root(&state_root);
        let runtime_options = options.runtime_options();
        assert_eq!(
            runtime_options.paths.as_ref().map(|p| &p.data_dir),
            Some(&paths.data_dir)
        );
        assert_eq!(
            runtime_options.state_root.as_deref(),
            Some(state_root.as_path())
        );
    }
}
