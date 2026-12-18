//! Session cwd is a per-step snapshot. Never change the process working directory.
use crate::ToolError;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Resolve the session's saved cwd, or its launch directory on first use.
pub type WorkingDirectoryResolver =
    dyn Fn(Uuid, &Path, &Path) -> Result<PathBuf, ToolError> + Send + Sync;
pub(super) type DirectorySource = Arc<OnceLock<Arc<WorkingDirectoryResolver>>>;

pub(super) struct StepDirectory {
    pub(super) path: PathBuf,
    pub(super) unavailable: bool,
    pub(super) multiple_changes: bool,
}
impl StepDirectory {
    pub(super) fn resolve(
        source: &DirectorySource,
        session: Uuid,
        root: &Path,
        default: &Path,
    ) -> Self {
        let current = source.get().map_or_else(
            || Ok(default.to_owned()),
            |lookup| lookup(session, root, default),
        );
        let unavailable = current.is_err();
        Self {
            path: current.unwrap_or_else(|_| root.to_owned()),
            unavailable,
            multiple_changes: false,
        }
    }

    pub(super) fn describe(&self, root: &Path, prompt: &mut String) {
        if self.unavailable {
            prompt.insert_str(0,"The saved working directory is unavailable. Call cd with path=null to reset or use an absolute workspace directory before continuing.\n\n");
        } else if self.path != root {
            let path = serde_json::Value::String(crate::normalize_path(&self.path));
            prompt.insert_str(0,&format!("Current working directory (path data): {path}\nRelative tool paths resolve here. The workspace boundary is unchanged.\n\n"));
        }
    }
}

tokio::task_local! {
    pub(super) static MUTATION_BASE: PathBuf;
}

/// The step directory during synchronous `Tool::affected_paths` resolution.
/// Standalone tools may fall back to their usual process working directory.
pub fn mutation_base() -> Option<PathBuf> {
    MUTATION_BASE.try_with(Clone::clone).ok()
}
