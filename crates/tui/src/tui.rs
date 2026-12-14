//! Interactive TUI entry seam.
//!
//! T2.E1 owns the CLI, the shared runtime and the headless `run` mode; the
//! interactive Ratatui screens are added by **T2.E2**. This module is the
//! deliberately small seam between them:
//!
//! * [`TuiOptions`] carries the launch parameters resolved by the CLI
//!   ([`workspace_root`](TuiOptions::workspace_root), optional model override,
//!   initial agent mode) and converts them into [`RuntimeOptions`] with
//!   [`PermissionMode::Interactive`] through [`TuiOptions::runtime_options`];
//! * [`run_tui`] is the single entry point the `tui` subcommand (and a bare
//!   `opencode-rs` invocation) calls. In T2.E1 it prints
//!   [`TUI_PLACEHOLDER_MESSAGE`] to stderr and returns
//!   [`TUI_PLACEHOLDER_EXIT_CODE`] without touching the terminal; T2.E2 replaces
//!   this body with the real Ratatui event loop.
//!
//! # How T2.E2 should fill this seam
//!
//! 1. Build the shared runtime from [`TuiOptions::runtime_options`] with
//!    `Runtime::build`; surface MCP `Failed` outcomes as warnings.
//! 2. Subscribe to `runtime.events` **before** calling `runtime.create_session`
//!    so the `SessionCreated` event is delivered to the UI.
//! 3. Create a runner with `runtime.runner_for(&session)`. For a new prompt,
//!    call `runner.run_turn(prompt)` in a task while rendering events and
//!    answering `AgentEvent::PermissionRequested` through
//!    `runtime.permission_engine.respond(request.id, decision)`
//!    (`PermissionDecision::AllowAlways` persists through the runtime's
//!    approval hook).
//! 4. Map turn completion / denials / cancellation to exit codes with
//!    `runtime::exit_code_for(&outcome, runtime.permission_tracker.is_denied())`,
//!    and call `runtime.shutdown().await` before returning.
//! 5. Keep tracing logs on the file sink installed by the CLI; never write
//!    logs to the terminal.

use std::path::PathBuf;

use thiserror::Error;

use opencode_core::mode::AgentMode;
use opencode_core::permission::engine::PermissionMode;

use crate::runtime::{RuntimeError, RuntimeOptions};

/// Stderr message printed by the T2.E1 placeholder entry point.
pub const TUI_PLACEHOLDER_MESSAGE: &str = "opencode-rs: the interactive TUI is added in T2.E2; use `opencode-rs run \"<prompt>\"` for a headless run.";

/// Exit code returned by the placeholder until T2.E2 replaces it.
pub const TUI_PLACEHOLDER_EXIT_CODE: i32 = 1;

/// Launch parameters for the interactive TUI.
#[derive(Debug, Clone)]
pub struct TuiOptions {
    /// Canonical workspace root the TUI operates in.
    pub workspace_root: PathBuf,
    /// Initial agent mode for new sessions.
    pub mode: AgentMode,
    /// Optional model id override (`--model`).
    pub model: Option<String>,
}

impl TuiOptions {
    /// Start with `workspace_root`, [`AgentMode::Build`] and no model override.
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            mode: AgentMode::Build,
            model: None,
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

    /// Runtime options for an interactive session: same workspace/mode/model,
    /// but [`PermissionMode::Interactive`] so `Ask` prompts reach the UI modal
    /// instead of being denied.
    pub fn runtime_options(&self) -> RuntimeOptions {
        let mut options = RuntimeOptions::new(self.workspace_root.clone())
            .with_mode(self.mode)
            .with_permission_mode(PermissionMode::Interactive);
        if let Some(model) = &self.model {
            options = options.with_model(model.clone());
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

/// Entry point for the interactive terminal UI.
///
/// T2.E1 ships only this documented placeholder: it writes
/// [`TUI_PLACEHOLDER_MESSAGE`] to stderr and returns
/// [`TUI_PLACEHOLDER_EXIT_CODE`] (a non-zero exit code) without initializing
/// the terminal. T2.E2 replaces the body with the Ratatui event loop described
/// in the [module documentation](self); the signature and [`TuiOptions`] are
/// the seam contract with the CLI.
pub async fn run_tui(options: TuiOptions) -> Result<i32, TuiError> {
    let _ = options;
    eprintln!("{TUI_PLACEHOLDER_MESSAGE}");
    Ok(TUI_PLACEHOLDER_EXIT_CODE)
}
