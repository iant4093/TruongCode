//! `.gitignore`-aware glob tool (owned by T1.B2).

use std::time::SystemTime;

use async_trait::async_trait;
use globset::GlobBuilder;
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::search::{self, display_path};

/// Maximum number of matching files returned by one `glob` call.
const MAX_GLOB_RESULTS: usize = 200;

/// Search for files whose path matches a glob pattern.
#[derive(Debug, Default, Clone, Copy)]
pub struct GlobTool;

impl GlobTool {
    pub fn new() -> Self {
        Self
    }

    /// Keep the continuation on the same bounded page as all returned paths.
    pub fn for_agent() -> impl Tool {
        search::AgentPage(Self)
    }
}

#[derive(Debug, Deserialize)]
struct GlobArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(flatten)]
    options: search::Options,
}

#[async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Search file paths using a glob pattern (examples: \"**/*.ts\", \"src/**/*.tsx\"). \
             Respects .gitignore. Returns matching files sorted by modification time, newest first.",
            json!({
                "type": "object",
                "properties": {
                    "offset": {"type":"integer","minimum":1,"description":"First result to return (1-based)."},
                    "limit": {"type":"integer","minimum":1,"description":"Results per page, capped at 200."},
                    "hidden": {"type":"boolean","description":"Include hidden paths while respecting ignore rules. Defaults to false."},
                    "pattern": {
                        "type": "string",
                        "description": "A file name or pattern like \"*.rs\" matches at any depth. Use \"./*.rs\" for the search directory only, or \"src/**/*.rs\" for paths below it."
                    },
                    "path": {
                        "type": "string",
                        "description": "Directory to search. Defaults to \".\" (the working directory)."
                    }
                },
                "required": ["pattern"]
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Glob)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: GlobArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;

        // Like grep's include filter, test bare patterns against each file
        // name. Decide before stripping an explicit search-root anchor.
        let basename_only = !args.pattern.contains(['/', '\\']);
        let normalized_pattern = args
            .pattern
            .strip_prefix('.')
            .and_then(|rest| rest.strip_prefix(std::path::is_separator))
            .unwrap_or(&args.pattern);
        let matcher = GlobBuilder::new(normalized_pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| {
                ToolError::InvalidInput(format!("invalid glob pattern `{}`: {error}", args.pattern))
            })?
            .compile_matcher();

        let page = args.options.page(MAX_GLOB_RESULTS)?;
        let action = PermissionAction::Glob;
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
                    "search path is not a directory: {root_display}"
                )));
            }

            let walker = args.options.walker(&guarded, filter).build();

            let mut matches = search::Ranked::new(page);
            for entry in walker.flatten() {
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                if entry.depth() == 0 {
                    continue;
                }
                if !entry
                    .file_type()
                    .is_some_and(|file_type| file_type.is_file())
                {
                    continue;
                }
                let candidate = if basename_only {
                    std::path::Path::new(entry.file_name())
                } else {
                    entry.path().strip_prefix(&root).unwrap_or(entry.path())
                };
                if !matcher.is_match(candidate) {
                    continue;
                }
                let modified = entry
                    .metadata()
                    .ok()
                    .and_then(|metadata| metadata.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let path = display_path(entry.path(), &ctx.working_dir);
                let bytes = path.capacity();
                matches.push((std::cmp::Reverse(modified), path), bytes)?;
            }

            // Newest first; equal mtimes fall back to the path so the ordering is
            // deterministic across filesystems with coarse timestamp resolution.
            let (rows, more) = matches.select();
            let rows = rows.into_iter().map(|(_, path)| path).collect();
            page.finish(rows, more, "No files found", json!({}))
        })
        .await
    }
}
