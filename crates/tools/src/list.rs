//! `.gitignore`-aware directory tree tool (owned by T1.B2).

use std::path::Path;

use async_trait::async_trait;
use ignore::WalkBuilder;
use opencode_core::{
    normalize_path, PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::path_guard::guard_workspace_path;

/// Maximum number of entries returned by one `list` call.
const MAX_LIST_ENTRIES: usize = 200;

/// Default number of directory levels shown below the search root.
const DEFAULT_DEPTH: u64 = 2;

/// List files and directories below a path.
#[derive(Debug, Default, Clone, Copy)]
pub struct ListTool;

impl ListTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
struct ListArgs {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    depth: Option<u64>,
}

#[async_trait]
impl Tool for ListTool {
    fn name(&self) -> &str {
        "list"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "List files and directories under a path using a deterministic, .gitignore-aware tree. \
             Directories are suffixed with `/`; `depth` counts directory levels (1 = direct children).",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Directory to list. Defaults to \".\" (the working directory)."
                    },
                    "depth": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Directory levels to show (default 2; 1 = direct children)."
                    }
                }
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Read)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: ListArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;

        let depth_arg = args.depth.unwrap_or(DEFAULT_DEPTH);
        if depth_arg == 0 {
            return Err(ToolError::InvalidInput(
                "depth must be at least 1".to_owned(),
            ));
        }
        let depth = usize::try_from(depth_arg)
            .map_err(|_| ToolError::InvalidInput("depth is too large".to_owned()))?;

        let guarded = guard_workspace_path(ctx, args.path.as_deref().unwrap_or("."))?;
        let root = guarded.logical;
        ctx.check_permission(PermissionAction::Read, normalize_path(&root))
            .await?;

        let root_display = display_path(&root, &ctx.working_dir);
        let metadata = std::fs::metadata(&root).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => {
                ToolError::NotFound(format!("search path does not exist: {root_display}"))
            }
            _ => ToolError::Io(format!(
                "failed to read metadata for {root_display}: {error}"
            )),
        })?;
        if !metadata.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "list path is not a directory: {root_display}"
            )));
        }

        let walker = WalkBuilder::new(&root)
            .max_depth(Some(depth))
            .hidden(true)
            .git_ignore(true)
            .git_global(false)
            .git_exclude(true)
            .ignore(true)
            .parents(true)
            .require_git(false)
            .follow_links(false)
            .build();

        let mut entries: Vec<(String, bool)> = Vec::new();
        for entry in walker.flatten() {
            if entry.depth() == 0 {
                continue;
            }
            let is_dir = entry
                .file_type()
                .is_some_and(|file_type| file_type.is_dir());
            entries.push((display_path(entry.path(), &ctx.working_dir), is_dir));
        }

        // Deterministic order independent of filesystem directory iteration.
        entries.sort_by(|left, right| left.0.cmp(&right.0));

        let truncated = entries.len() > MAX_LIST_ENTRIES;
        entries.truncate(MAX_LIST_ENTRIES);
        let count = entries.len();

        let content = if entries.is_empty() {
            "No files or directories found".to_owned()
        } else {
            let mut lines: Vec<String> = entries
                .into_iter()
                .map(|(path, is_dir)| if is_dir { format!("{path}/") } else { path })
                .collect();
            if truncated {
                lines.push(format!(
                    "(Results are truncated: showing first {MAX_LIST_ENTRIES} entries. \
                     Use a smaller depth or a more specific path for fewer results.)"
                ));
            }
            lines.join("\n")
        };

        Ok(ToolOutput {
            content,
            diff: None,
            metadata: json!({ "count": count, "truncated": truncated, "depth": depth_arg }),
            truncated,
            images: Vec::new(),
        })
    }
}

/// Render a path for LLM-bound output with `/` separators: relative to the
/// working directory when it lives inside it, otherwise absolute.
fn display_path(path: &Path, working_dir: &Path) -> String {
    match path.strip_prefix(working_dir) {
        Ok(relative) if !relative.as_os_str().is_empty() => normalize_path(relative),
        Ok(_) => ".".to_owned(),
        Err(_) => normalize_path(path),
    }
}
