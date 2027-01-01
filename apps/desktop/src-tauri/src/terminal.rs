//! Native desktop terminal commands and callbacks for the workbench.
//! The shared PTY manager owns typed launch settings, child environment,
//! process teardown and stream limits. Only this adapter emits IPC events.
//!
//! # Wire contract
//!
//! Commands (all async, so the webview never blocks on a slow PTY write):
//!
//! * `terminal_open(cwd?, cols, rows, shell?, expectedWorkspace, deferOutput?) -> TerminalInfo`
//! * `terminal_attach(id, expectedWorkspace, cwd?)` releases a deferred reader.
//! * `terminal_write(id, data)`
//! * `terminal_resize(id, cols, rows)`
//! * `terminal_list() -> TerminalInfo[]`
//! * `terminal_close(id) -> bool`
//! * `terminal_close_all() -> usize`
//! * `list_terminal_shells() -> TerminalShellInfo[]`
//!
//! Events (emitted from owned OS threads, never the UI thread):
//!
//! * `tc://terminal-output` `{ id, data_base64 }` — raw PTY bytes, base64 so
//!   the webview receives the exact byte stream (xterm writes a `Uint8Array`).
//! * `tc://terminal-exit` `{ id, code, signal }` — `code` is `null` when the
//!   shell was terminated by a signal (`signal` carries the name then).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;

use crate::app::AppRuntime;
pub use opencode_tools::terminal::*;

mod links;
pub use links::TerminalFileLink;
pub(crate) use links::TerminalLinks;

/// Tauri event carrying raw PTY output bytes (base64-encoded).
pub const TERMINAL_OUTPUT_EVENT: &str = "tc://terminal-output";
/// Tauri event carrying the exit status of a terminal's shell process.
pub const TERMINAL_EXIT_EVENT: &str = "tc://terminal-exit";

/// Emits terminal events through the Tauri app handle (`tc://terminal-*`).
pub struct TauriTerminalSink<R: tauri::Runtime = tauri::Wry> {
    app: AppHandle<R>,
}

impl<R: tauri::Runtime> TauriTerminalSink<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> TerminalEventSink for TauriTerminalSink<R> {
    fn output(&self, event: &TerminalOutputEvent) {
        let _ = self.app.emit_filter(
            TERMINAL_OUTPUT_EVENT,
            event,
            crate::settings_window::workbench_target,
        );
    }

    fn exit(&self, event: &TerminalExitEvent) {
        let _ = self.app.emit_filter(
            TERMINAL_EXIT_EVENT,
            event,
            crate::settings_window::workbench_target,
        );
    }
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Check the exact workspace key used in the snapshot before accepting a new
/// shell. An absolute child of a newly selected parent workspace is not the
/// same target, even when both paths would pass the ordinary cwd check.
pub(crate) fn checked_terminal_cwd(
    workspace: &Path,
    expected_workspace: &str,
    cwd: Option<&str>,
) -> Result<PathBuf, String> {
    if expected_workspace.is_empty()
        || opencode_core::normalize_path(workspace) != expected_workspace
    {
        return Err(
            "The active project changed. Open a terminal in the current project.".to_owned(),
        );
    }
    resolve_terminal_cwd(workspace, cwd)
}

/// Only identity crosses IPC. Resolve the saved directory on the host and
/// require the same owner and physical directory before releasing output.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TerminalChat {
    pub(crate) session_id: Uuid,
    pub(crate) created_at: i64,
    pub(crate) parent_id: Option<Uuid>,
}

fn terminal_chat(cwd: Option<serde_json::Value>) -> Result<Option<TerminalChat>, String> {
    cwd.map(serde_json::from_value)
        .transpose()
        .map_err(|_| "Choose a chat directory inside the active workspace.".to_owned())
}

/// The original ID-only form remains the default. Only the host can
/// choose the startup code for an explicitly enabled shell.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum TerminalShellChoice {
    Id(String),
    WithMarks {
        id: String,
        marks: WindowsPromptMarks,
    },
}

impl TerminalShellChoice {
    fn parts(self) -> (String, WindowsPromptMarks) {
        match self {
            Self::Id(id) => (id, WindowsPromptMarks::default()),
            Self::WithMarks { id, marks } => (id, marks),
        }
    }
}

/// Open a new terminal in the displayed chat (`cwd` is its owner or null).
///
/// `shell` is optional and backward compatible: omitted/`null`/`"default"`
/// keep the `$SHELL` login shell. Curated ids (`zsh`, `bash`, `sh`; Windows:
/// pwsh, powershell, cmd, gitbash, wsl) are validated on the host. Git Bash
/// and WSL use trusted installation paths. Unknown IDs fail before a PTY is
/// created.
#[tauri::command]
pub async fn terminal_open<R: tauri::Runtime>(
    app: AppHandle<R>,
    cwd: Option<serde_json::Value>,
    cols: u16,
    rows: u16,
    shell: Option<TerminalShellChoice>,
    expected_workspace: String,
    defer_output: Option<bool>,
) -> Result<TerminalInfo, String> {
    let runtime = app
        .try_state::<Arc<AppRuntime>>()
        .ok_or("Runtime is unavailable.")?;
    let terminals = app
        .try_state::<Arc<TerminalManager>>()
        .ok_or("Terminal is unavailable.")?;
    let chat = terminal_chat(cwd)?;
    let (shell, marks) = shell.map(TerminalShellChoice::parts).unzip();
    runtime
        .with_terminal_launch(
            &expected_workspace,
            chat,
            |target, owner, project, visit| {
                let review = terminals
                    .prepare_reviewed(&project.workspace_root, target, shell.as_deref())?
                    .with_prompt_marks(marks.unwrap_or_default());
                // with_terminal_directory keeps the displayed session locked
                // until registration completes. Preserve immediate clients by
                // releasing their reader once its navigation scope is bound.
                let proof = crate::app::terminal_stamp(&project.workspace_root, target);
                let info = terminals.open_reviewed(&review, cols, rows, owner, || true, || {})?;
                terminals.bind_workspace_scope(&info.id, project, target, visit, proof);
                if defer_output != Some(true) {
                    if let Err(error) = terminals.attach(&info.id, owner) {
                        terminals.close(&info.id);
                        return Err(error);
                    }
                }
                Ok(info)
            },
        )
        .await
}

/// Release the reader only after the workbench can route its first event.
#[tauri::command]
pub async fn terminal_attach(
    runtime: State<'_, Arc<AppRuntime>>,
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
    expected_workspace: String,
    cwd: Option<serde_json::Value>,
) -> Result<(), String> {
    let chat = terminal_chat(cwd)?;
    runtime
        .with_terminal_launch(&expected_workspace, chat, |_, owner, _, visit| {
            if !terminals.in_visit(&id, visit) {
                return Err("Open the terminal again in its original project.".to_owned());
            }
            terminals.attach(&id, owner)
        })
        .await
}

/// List the selectable terminal shells (`default` + curated names) with
/// resolved availability and sanitized labels/paths.
#[tauri::command]
pub async fn list_terminal_shells() -> Result<Vec<TerminalShellInfo>, String> {
    Ok(discover_terminal_shells(&ShellEnvironment::from_process()))
}

/// Return only attached shells from this exact project and directory.
/// Shell IDs identify candidates. They are never evidence of ownership.
#[tauri::command]
pub async fn terminal_resume(
    runtime: State<'_, Arc<AppRuntime>>,
    terminals: State<'_, Arc<TerminalManager>>,
    expected_workspace: String,
    ids: Vec<String>,
) -> Result<Vec<String>, String> {
    runtime
        .resume_terminals(&terminals, &expected_workspace, ids)
        .await
}

/// Send input to a terminal.
#[tauri::command]
pub async fn terminal_write(
    runtime: State<'_, Arc<AppRuntime>>,
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
    data: String,
) -> Result<(), String> {
    runtime.check_terminal_visit(&terminals, &id).await?;
    terminals.write(&id, &data)
}

/// Resize a terminal's PTY.
#[tauri::command]
pub async fn terminal_resize(
    runtime: State<'_, Arc<AppRuntime>>,
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    runtime.check_terminal_visit(&terminals, &id).await?;
    terminals.resize(&id, cols, rows)
}

/// List live terminals in creation order.
#[tauri::command]
pub async fn terminal_list(
    terminals: State<'_, Arc<TerminalManager>>,
) -> Result<Vec<TerminalInfo>, String> {
    let manager = Arc::clone(terminals.inner());
    Ok(manager.list())
}

/// Close one terminal (idempotent: `false` when it already exited).
#[tauri::command]
pub async fn terminal_close(
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
) -> Result<bool, String> {
    let manager = Arc::clone(terminals.inner());
    Ok(manager.close(&id))
}

/// Close every live terminal (workspace switch / app exit).
#[tauri::command]
pub async fn terminal_close_all(
    terminals: State<'_, Arc<TerminalManager>>,
) -> Result<usize, String> {
    let manager = Arc::clone(terminals.inner());
    Ok(manager.close_all())
}

#[cfg(test)]
mod shell_choice_tests {
    use super::*;

    #[test]
    fn terminal_prompt_choice_is_optional_typed_and_closed_to_commands() {
        for value in [r#""pwsh""#, r#"{"id":"pwsh","marks":{}}"#] {
            let (id, marks) = serde_json::from_str::<TerminalShellChoice>(value)
                .unwrap()
                .parts();
            assert_eq!(id, "pwsh");
            assert_eq!(marks, WindowsPromptMarks::default());
        }
        let (id, marks) =
            serde_json::from_str::<TerminalShellChoice>(r#"{"id":"default","marks":{"cmd":true}}"#)
                .unwrap()
                .parts();
        assert_eq!(id, "default");
        assert_ne!(marks, WindowsPromptMarks::default());
        for value in [
            r#"{"id":"pwsh","marks":{},"command":"echo"}"#,
            r#"{"id":"pwsh","marks":{"pwsh":"true"}}"#,
            r#"{"id":"pwsh","marks":{"other":true}}"#,
            r#"{"marks":{"cmd":true}}"#,
        ] {
            assert!(serde_json::from_str::<TerminalShellChoice>(value).is_err());
        }
    }
}
