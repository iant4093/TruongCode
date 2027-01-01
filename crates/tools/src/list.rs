//! `.gitignore`-aware directory tree tool (owned by T1.B2).

use async_trait::async_trait;
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::search::{self, display_path};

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

    /// Keep the continuation on the same bounded page as all returned paths.
    pub fn for_agent() -> impl Tool {
        search::AgentPage(Self)
    }
}

#[derive(Debug, Deserialize)]
struct ListArgs {
    #[serde(default)]
    path: Option<String>,
    #[serde(flatten)]
    options: search::Options,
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
             Directories are suffixed with `/`. Directory links inside the workspace are marked but not traversed. \
             `depth` counts directory levels (1 = direct children).",
            json!({
                "type": "object",
                "properties": {
                    "offset": {"type":"integer","minimum":1,"description":"First result to return (1-based)."},
                    "limit": {"type":"integer","minimum":1,"description":"Results per page, capped at 200."},
                    "exclude": search::exclude_schema(),
                    "hidden": {"type":"boolean","description":"Include hidden paths while respecting ignore rules. Defaults to false."},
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
        let args: ListArgs = search::arguments(args, &["depth"], &[])?;

        let depth_arg = args.depth.unwrap_or(DEFAULT_DEPTH);
        if depth_arg == 0 {
            return Err(ToolError::InvalidInput(
                "depth must be at least 1".to_owned(),
            ));
        }
        let depth = usize::try_from(depth_arg)
            .map_err(|_| ToolError::InvalidInput("depth is too large".to_owned()))?;

        let page = args.options.page(MAX_LIST_ENTRIES)?;
        let action = PermissionAction::Read;
        search::run(ctx, action, args.path, move |guarded, ctx, filter| {
            let root = guarded.logical.clone();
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

            let walker = args
                .options
                .walker(&guarded, filter.clone())
                .max_depth(Some(depth))
                .build();

            let mut entries = search::Ranked::new(page);
            for entry in walker {
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                let Some(entry) = search::walk_entry(entry, &root_display)? else {
                    continue;
                };
                if entry.depth() == 0 {
                    continue;
                }
                let is_dir = if entry.path_is_symlink() {
                    let Some(directory) = filter.link_is_directory(entry.path()) else {
                        continue;
                    };
                    // The walker sees a link, so directory-only exclusions
                    // cannot be applied until after its target is checked.
                    if directory && args.options.exclude.matches(entry.path(), &root, true) {
                        continue;
                    }
                    directory
                } else {
                    entry
                        .file_type()
                        .is_some_and(|file_type| file_type.is_dir())
                };
                let path = display_path(entry.path(), &ctx.working_dir);
                let bytes = path.capacity();
                entries.push((path, is_dir), bytes)?;
            }

            // Deterministic order independent of filesystem directory iteration.
            let (rows, more) = entries.select();
            let rows = rows
                .into_iter()
                .map(|(path, is_dir)| if is_dir { format!("{path}/") } else { path })
                .collect();
            page.finish(
                rows,
                more,
                "No files or directories found",
                json!({"depth": depth_arg}),
            )
        })
        .await
    }
}
