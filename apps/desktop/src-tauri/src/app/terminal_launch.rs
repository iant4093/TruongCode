//! Resolve interactive terminals from the actual displayed chat. Existing
//! shells keep running in their own directories as the user navigates.

use super::AppRuntime;
use crate::terminal::{checked_terminal_cwd, TerminalChat};
use std::path::Path;

const CHANGED: &str = "The active chat or directory changed. Open a terminal again.";
const UNAVAILABLE: &str =
    "The chat directory is unavailable. Use /cd --reset to return to the workspace.";

impl AppRuntime {
    /// Capture and use the display under the same lock. Repeating the checks
    /// at attach rejects an intervening chat switch or a changed /cd before
    /// startup input can reach the shell. The key stays inside the host.
    pub(crate) async fn with_terminal_directory<T>(
        &self,
        expected_workspace: &str,
        chat: Option<TerminalChat>,
        run: impl FnOnce(&Path, &str) -> Result<T, String>,
    ) -> Result<T, String> {
        let state = self.inner.lock().await;
        if state.retired || state.display_switching || state.transitioning {
            return Err(CHANGED.into());
        }
        let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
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
                run(&workspace, expected_workspace)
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
        run(&cwd, &owner)
    }
}
