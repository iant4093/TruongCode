//! Line-numbered file reader (owned by T1.B1).

use std::io::ErrorKind;
use std::path::Path;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use opencode_core::event::AgentEvent;
use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::file_tracker::blake3_hex;
use crate::path_guard::guard_workspace_path;

/// Default (and documented) maximum number of lines returned by [`ReadTool`].
pub const DEFAULT_READ_LIMIT: usize = 2000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

/// Reads a UTF-8 text file and prefixes every returned line with its 1-based
/// line number as `"{line_no}: {line}"`.
///
/// * `offset` is the 1-based first line to return (default `1`).
/// * `limit` is the maximum number of lines to return (default and documented
///   cap [`DEFAULT_READ_LIMIT`] = 2000).
/// * A successful read records the BLAKE3 hex digest of the raw file bytes in
///   the session [`opencode_core::FileTracker`], so a later `edit` can verify
///   freshness.
/// * Binary files (NUL bytes) and non-UTF-8 files are rejected with
///   [`ToolError::InvalidInput`]; the tracker is not touched and nothing is
///   published.
/// * When an LSP client is configured, diagnostics for the file are fetched
///   after the read and published as
///   [`AgentEvent::DiagnosticsUpdated`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadTool;

impl ReadTool {
    /// Create the `read` tool.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Read a text file. Each output line is prefixed with its 1-based line number as \
             `{line_no}: {line}`; the prefix is not part of the file content. Use offset \
             (1-based starting line, default 1) and limit (maximum lines, default 2000) to \
             page through large files. Binary and non-UTF-8 files are rejected.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File to read"
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-based line number to start reading from (defaults to 1)"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum number of lines to read (defaults to 2000)"
                    }
                },
                "required": ["path"],
                "additionalProperties": false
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
        let args: ReadArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        let offset = args.offset.unwrap_or(1);
        let limit = args.limit.unwrap_or(DEFAULT_READ_LIMIT);
        if offset == 0 {
            return Err(ToolError::InvalidInput(
                "offset must be a positive integer (1-based)".to_owned(),
            ));
        }
        if limit == 0 {
            return Err(ToolError::InvalidInput(
                "limit must be a positive integer".to_owned(),
            ));
        }

        // Validate the real (symlink-resolved) target before any permission
        // request: a workspace symlink that points outside is a containment
        // failure, not something a permission prompt can authorize.
        let guarded = guard_workspace_path(ctx, &args.path)?;
        let resolved = guarded.logical;
        let read_path = guarded.canonical;
        let target = normalize_path(&resolved);
        ctx.check_permission(PermissionAction::Read, target.clone())
            .await?;

        let bytes = match tokio::fs::read(&read_path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(ToolError::NotFound(target));
            }
            Err(error) => {
                return Err(ToolError::Io(format!("failed to read {target}: {error}")));
            }
        };
        if bytes.contains(&0) {
            return Err(ToolError::InvalidInput(format!(
                "{target} is a binary file (contains NUL bytes)"
            )));
        }
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| ToolError::InvalidInput(format!("{target} is not valid UTF-8 text")))?;

        let hash = blake3_hex(&bytes);
        ctx.file_tracker.record(&resolved, &hash);

        let all_lines: Vec<&str> = text.lines().collect();
        let total_lines = all_lines.len();
        let start_index = (offset - 1).min(total_lines);
        let end_index = start_index.saturating_add(limit).min(total_lines);
        let mut content = String::new();
        for (index, line) in all_lines[start_index..end_index].iter().enumerate() {
            let line_number = start_index + index + 1;
            content.push_str(&format!("{line_number}: {line}\n"));
        }
        let truncated = end_index < total_lines;

        publish_diagnostics(ctx, &resolved).await;

        Ok(ToolOutput {
            content,
            diff: None,
            metadata: json!({
                "path": target,
                "total_lines": total_lines,
                "offset": offset,
                "limit": limit,
                "lines_returned": end_index - start_index,
                "truncated": truncated,
            }),
            truncated,
            images: Vec::new(),
        })
    }
}

/// Fetch diagnostics for `path` when an LSP client is configured and publish
/// them as [`AgentEvent::DiagnosticsUpdated`]. A missing client is a no-op.
pub(crate) async fn publish_diagnostics(ctx: &ToolContext, path: &Path) {
    let Some(client) = &ctx.lsp_client else {
        return;
    };
    let diagnostics = client.diagnostics(path).await;
    ctx.events.publish(AgentEvent::DiagnosticsUpdated {
        session_id: ctx.session_id,
        path: normalize_path(path),
        diagnostics,
    });
}
