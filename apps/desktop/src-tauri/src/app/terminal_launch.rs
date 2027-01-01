//! Resolve interactive terminals from the actual displayed chat. Existing
//! shells keep running in their own directories as the user navigates.

use super::AppRuntime;
use crate::terminal::{
    checked_terminal_cwd, TerminalChat, TerminalFileLink, TerminalLinks, TerminalManager,
};
use crate::workspace_files::WorkspaceFileContent;
use opencode_tui::runtime::Runtime;
use std::path::Path;
use std::sync::Arc;

const CHANGED: &str = "The active chat or directory changed. Open a terminal again.";
const UNAVAILABLE: &str =
    "The chat directory is unavailable. Use /cd --reset to return to the workspace.";

impl AppRuntime {
    pub(crate) async fn with_terminal_directory<T>(
        &self,
        expected_workspace: &str,
        chat: Option<TerminalChat>,
        run: impl FnOnce(&Path, &str, &Arc<Runtime>) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_terminal_launch(expected_workspace, chat, |path, owner, project, _| {
            run(path, owner, project)
        })
        .await
    }

    /// Capture and use the display under the same lock. Repeating the checks
    /// at attach rejects an intervening chat switch or a changed /cd before
    /// startup input can reach the shell. The key stays inside the host.
    pub(crate) async fn with_terminal_launch<T>(
        &self,
        expected_workspace: &str,
        chat: Option<TerminalChat>,
        run: impl FnOnce(&Path, &str, &Arc<Runtime>, &Arc<()>) -> Result<T, String>,
    ) -> Result<T, String> {
        let state = self.inner.lock().await;
        if state.retired || state.display_switching || state.transitioning {
            return Err(CHANGED.into());
        }
        let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
        if state.open_in_root.is_some() {
            state.check_local_root(runtime)?;
        }
        let workspace = checked_terminal_cwd(&runtime.workspace_root, expected_workspace, None)?;
        // Reject a workspace directory replaced by a link, including a
        // draft without a session-scoped directory to validate.
        if super::canonicalize_workspace(&workspace).map_err(|_| UNAVAILABLE)?
            != runtime.workspace_root
        {
            return Err(CHANGED.into());
        }
        let (Some(expected), Some(display)) = (&chat, &state.session) else {
            return if chat.is_none() && state.session.is_none() {
                run(
                    &runtime.workspace_root,
                    expected_workspace,
                    runtime,
                    &state.terminal_visit,
                )
            } else {
                Err(CHANGED.into())
            };
        };
        if display.id != expected.session_id
            || display.created_at != expected.created_at
            || display.parent_id != expected.parent_id
            || display.workspace_path != expected_workspace
        {
            return Err(CHANGED.into());
        }
        let row = runtime
            .repository
            .get_session(display.id)
            .map_err(|_| CHANGED)?
            .ok_or(CHANGED)?;
        if row.workspace_path != expected_workspace
            || row.created_at != display.created_at
            || row.parent_id != display.parent_id
        {
            return Err(CHANGED.into());
        }
        let cwd = runtime
            .session_working_directory(row.id)
            .map_err(|_| UNAVAILABLE)?;
        let owner = serde_json::to_string(&(
            expected_workspace,
            row.id,
            row.created_at,
            row.parent_id,
            &cwd,
        ))
        .map_err(|_| UNAVAILABLE)?;
        run(&cwd, &owner, runtime, &state.terminal_visit)
    }

    /// Bind input to this visit without doing filesystem work on each
    /// keystroke or holding the application lock across blocking PTY I/O.
    pub(crate) async fn check_terminal_visit(
        &self,
        terminals: &TerminalManager,
        id: &str,
    ) -> Result<(), String> {
        let state = self.inner.lock().await;
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.runtime.is_none()
            || !terminals.in_visit(id, &state.terminal_visit)
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(crate) async fn resume_terminals(
        &self,
        terminals: &TerminalManager,
        workspace: &str,
        ids: Vec<String>,
    ) -> Result<Vec<String>, String> {
        if ids.is_empty()
            || ids.len() > opencode_tools::terminal::DEFAULT_MAX_SESSIONS
            || ids.iter().enumerate().any(|(i, id)| {
                id.len() != 36 || uuid::Uuid::parse_str(id).is_err() || ids[..i].contains(id)
            })
        {
            return Err(CHANGED.into());
        }
        let state = self.inner.lock().await;
        let runtime = state.open_in_runtime(workspace).ok_or(CHANGED)?;
        state.check_local_root(runtime)?;
        Ok(ids
            .into_iter()
            .filter(|id| {
                terminals.resume_workspace_scope(id, runtime, &state.terminal_visit, |cwd| {
                    terminal_stamp(&runtime.workspace_root, cwd)
                })
            })
            .collect())
    }

    async fn terminal_project(&self) -> Result<Arc<Runtime>, String> {
        let state = self.inner.lock().await;
        if state.retired || state.display_switching || state.transitioning {
            return Err(CHANGED.into());
        }
        state.runtime.clone().ok_or_else(|| CHANGED.into())
    }

    /// Use the ordinary bounded preview worker. It checks runtime ownership
    /// again after waiting for capacity and after reading the guarded file.
    pub(crate) async fn read_terminal_file(
        &self,
        terminals: Arc<TerminalManager>,
        link: TerminalFileLink,
        path: &str,
    ) -> Result<WorkspaceFileContent, String> {
        let project = self.terminal_project().await?;
        let original = Arc::clone(&project);
        let file = self
            .read_preview(path, Some(&project.workspace_key), move |root, raw| {
                terminals.read_link(&original, root, &link, raw)
            })
            .await?;
        if !Arc::ptr_eq(&self.terminal_project().await?, &project) {
            return Err(CHANGED.into());
        }
        Ok(file)
    }
}

/// A directory name alone is not an identity. Never probe an old directory
/// outside this root. Require both original folders, including the exact
/// project path even if the shell started under a nested checkout.
pub(crate) fn terminal_stamp(root: &Path, cwd: &Path) -> Option<String> {
    if !cwd.starts_with(root)
        || super::canonicalize_workspace(root).ok()? != root
        || super::canonicalize_workspace(cwd).ok()? != cwd
    {
        return None;
    }
    serde_json::to_string(&(
        root,
        crate::file_identity::stamp(root, true, true)?,
        cwd,
        crate::file_identity::stamp(cwd, true, true)?,
    ))
    .ok()
}
