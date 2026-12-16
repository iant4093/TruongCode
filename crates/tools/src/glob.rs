//! `.gitignore`-aware glob tool (owned by T1.B2).

use std::path::Path;
use std::time::SystemTime;

use async_trait::async_trait;
use globset::GlobBuilder;
use ignore::WalkBuilder;
use opencode_core::{
    normalize_path, PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::path_guard::guard_workspace_path;

/// Maximum number of matching files returned by one `glob` call.
const MAX_GLOB_RESULTS: usize = 200;

/// Search for files whose path matches a glob pattern.
#[derive(Debug, Default, Clone, Copy)]
pub struct GlobTool;

impl GlobTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
struct GlobArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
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
                    "pattern": {
                        "type": "string",
                        "description": "Glob pattern matched against paths relative to the search path (for example \"**/*.rs\")."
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
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;

        // Match with `literal_separator(true)` so `*` stays inside one path
        // component while `**` crosses directories (ordinary glob semantics).
        // A leading `./` is a no-op for paths relative to the search root.
        let normalized_pattern = args.pattern.strip_prefix("./").unwrap_or(&args.pattern);
        let matcher = GlobBuilder::new(normalized_pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| {
                ToolError::InvalidInput(format!("invalid glob pattern `{}`: {error}", args.pattern))
            })?
            .compile_matcher();

        let guarded = guard_workspace_path(ctx, args.path.as_deref().unwrap_or("."))?;
        let root = guarded.logical;
        ctx.check_permission(PermissionAction::Glob, normalize_path(&root))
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
                "search path is not a directory: {root_display}"
            )));
        }

        let walker = WalkBuilder::new(&root)
            .hidden(true)
            .git_ignore(true)
            .git_global(false)
            .git_exclude(true)
            .ignore(true)
            .parents(true)
            .require_git(false)
            .follow_links(false)
            .build();

        let mut matches: Vec<(String, SystemTime)> = Vec::new();
        for entry in walker.flatten() {
            if entry.depth() == 0 {
                continue;
            }
            if !entry
                .file_type()
                .is_some_and(|file_type| file_type.is_file())
            {
                continue;
            }
            let relative = entry.path().strip_prefix(&root).unwrap_or(entry.path());
            if !matcher.is_match(relative) {
                continue;
            }
            let modified = entry
                .metadata()
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            matches.push((display_path(entry.path(), &ctx.working_dir), modified));
        }

        // Newest first; equal mtimes fall back to the path so the ordering is
        // deterministic across filesystems with coarse timestamp resolution.
        matches.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));

        let truncated = matches.len() > MAX_GLOB_RESULTS;
        matches.truncate(MAX_GLOB_RESULTS);
        let count = matches.len();

        let content = if matches.is_empty() {
            "No files found".to_owned()
        } else {
            let mut lines: Vec<String> = matches.into_iter().map(|(path, _)| path).collect();
            if truncated {
                lines.push(format!(
                    "(Results are truncated: showing first {MAX_GLOB_RESULTS} matches. \
                     Consider using a more specific path or pattern.)"
                ));
            }
            lines.join("\n")
        };

        Ok(ToolOutput {
            content,
            diff: None,
            metadata: json!({ "count": count, "truncated": truncated }),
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
