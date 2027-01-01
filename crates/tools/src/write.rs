//! File write tool (owned by T1.B1).
//!
//! This module also hosts the small diff/path helpers shared by the mutating
//! file tools (`edit` and `apply_patch`), so they render exactly the same
//! unified-diff shape.

use crate::file_io::{self, Change, Original};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use opencode_core::path_util::{normalize_lexical, normalize_path};
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::file_tracker::blake3_hex;
use crate::path_guard::{guard_workspace_path, GuardedPath};
use crate::read::publish_diagnostics;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    content: String,
}

mod diff;
pub(crate) use diff::LiveDiff;

/// Which kind of change a unified diff describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffKind {
    Created,
    Modified,
    Deleted,
}

/// Model-facing path for `resolved`: workspace-relative when the file lives
/// under `ctx.workspace_root`, otherwise the normalized absolute path.
pub(crate) fn display_path(ctx: &ToolContext, resolved: &Path) -> String {
    if let Ok(relative) = resolved.strip_prefix(&ctx.workspace_root) {
        if !relative.as_os_str().is_empty() {
            return normalize_path(relative);
        }
    }
    // Canonical paths (for example after following an in-workspace symlink or
    // when the workspace root itself contains a symlink such as /var ->
    // /private/var on macOS) still display relative to the workspace.
    if let Ok(canonical_root) = std::fs::canonicalize(&ctx.workspace_root) {
        if let Ok(relative) = resolved.strip_prefix(&canonical_root) {
            if !relative.as_os_str().is_empty() {
                return normalize_path(relative);
            }
        }
    }
    normalize_path(resolved)
}

/// Best-effort path resolution for [`Tool::affected_paths`], which by frozen
/// contract receives only the raw argument JSON and no [`ToolContext`].
///
/// The dispatcher binds the current step directory during this synchronous
/// lookup. Standalone callers keep their process-directory fallback.
pub(crate) fn resolve_without_context(path: &str) -> PathBuf {
    let raw = Path::new(path);
    if raw.is_absolute() {
        normalize_lexical(raw)
    } else {
        opencode_core::agent::mutation_base()
            .or_else(|| std::env::current_dir().ok())
            .map_or_else(
                || normalize_lexical(raw),
                |cwd| normalize_lexical(&cwd.join(raw)),
            )
    }
}

/// A permission prompt or snapshot may have taken arbitrarily long. Check
/// both the logical mapping and the file type before opening the target.
pub(crate) fn check_text_target(
    ctx: &ToolContext,
    input: &str,
    expected: &GuardedPath,
) -> Result<(), ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    if guard_workspace_path(ctx, input)? != *expected {
        return Err(ToolError::StaleFile(
            "File target changed during the operation".into(),
        ));
    }
    match std::fs::symlink_metadata(&expected.canonical) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(ToolError::InvalidInput(
            "Target must be a regular file".into(),
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ToolError::Io(error.to_string())),
    }
}

/// Preserve the encoding marker and commit on the verified handle. Keep the
/// original available for rendering the exact before/after diff.
pub(crate) async fn commit_text(
    ctx: &ToolContext,
    target: GuardedPath,
    before: Option<Original>,
    mut next: String,
) -> Result<(String, Option<Original>), ToolError> {
    if before
        .as_deref()
        .is_some_and(|bytes| bytes.starts_with(b"\xef\xbb\xbf"))
        && !next.starts_with('\u{feff}')
    {
        next.insert(0, '\u{feff}');
    }
    file_io::check_file_size(next.len())?;
    let change = Change {
        target,
        before,
        after: Some(next),
        mode: None,
    };
    match file_io::commit(ctx, vec![change]).await?.pop() {
        Some(Change {
            before,
            after: Some(content),
            ..
        }) => Ok((content, before)),
        _ => Err(ToolError::Other("missing completed file change".into())),
    }
}

/// Creates or overwrites a file.
///
/// Mutating flow: `ensure_writable` → `edit` permission check → snapshot →
/// stale check → create parent directories → write. The snapshot is taken
/// before any file-system mutation, including for brand-new files, and a
/// snapshot failure aborts the write. An existing file with a tracker record
/// is re-hashed first and rejected with [`ToolError::StaleFile`] when it
/// changed since the last read/write; an existing file without a tracker
/// record proceeds after the snapshot.
///
/// On success the unified diff (new files diff against `/dev/null`) is
/// returned in [`ToolOutput::diff`] when it fits, the new BLAKE3 hash is recorded, and LSP
/// diagnostics are fetched and published when a client is configured.
#[derive(Debug, Clone, Default)]
pub struct WriteTool {
    formatters: crate::formatter::Formatters,
    pages: Option<crate::edit::ReadPages>,
}

impl WriteTool {
    /// Create the `write` tool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Share a bounded receipt with the edit tool, never file contents.
    pub fn with_read_pages(mut self, pages: crate::edit::ReadPages) -> Self {
        self.pages = Some(pages);
        self
    }

    /// Install trusted formatter commands for this runtime.
    pub fn with_formatters(mut self, formatters: crate::formatter::Formatters) -> Self {
        self.formatters = formatters;
        self
    }
}

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Write a file to the local filesystem, creating missing parent directories automatically. \
             Overwrites an existing file only when its hash matches the last read/write recorded in \
             the file tracker (or when no read was recorded yet). Preserves an existing UTF-8 BOM. Returns a unified diff. Use \
             `edit` for partial changes to existing files.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the file to create or overwrite"
                    },
                    "content": {
                        "type": "string",
                        "description": "Full content to write to the file"
                    }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Edit)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn affected_paths(&self, args: &Value) -> Vec<PathBuf> {
        match args.get("path").and_then(Value::as_str) {
            Some(path) => vec![resolve_without_context(path)],
            None => Vec::new(),
        }
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: WriteArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        ctx.ensure_writable()?;

        // Validate the real target and use the symlink-resolved canonical path
        // for every filesystem mutation/snapshot. The lexical path stays the
        // user-facing/permission/tracker key (and is only accepted when its
        // canonical target is inside the workspace).
        let guarded = guard_workspace_path(ctx, &args.path)?;
        let snapshot_path = guarded.snapshot_path();
        let resolved = guarded.logical.clone();
        let target = normalize_path(&resolved);
        let display = display_path(ctx, &resolved);
        guarded
            .check_edit(ctx, crate::proposal::write(&args.content))
            .await?;
        check_text_target(ctx, &args.path, &guarded)?;

        file_io::check_file_size(args.content.len())?;
        let existing = file_io::read(ctx, &guarded, file_io::FILE_LIMIT).await?;

        ctx.snapshots
            .snapshot(
                ctx.session_id,
                ctx.message_id,
                std::slice::from_ref(&snapshot_path),
            )
            .await
            .map_err(|error| ToolError::Snapshot(error.to_string()))?;

        if let Some(bytes) = &existing {
            if let Some(record) = ctx.file_tracker.get(&resolved) {
                let current_hash = blake3_hex(bytes);
                if record.hash != current_hash {
                    return Err(ToolError::StaleFile(format!(
                        "{display} changed since it was last read; re-read it before writing"
                    )));
                }
            }
        }

        let mut proposal = args.content;
        let mut report = crate::formatter::Report::default();
        self.formatters
            .apply(ctx, &guarded, &mut proposal, &mut report)
            .await?;
        let receipt = self
            .pages
            .as_ref()
            .filter(|_| proposal.len() <= opencode_core::agent::MAX_TOOL_OUTPUT_BYTES)
            .map(|pages| (pages, guarded.clone()));
        let (content, existing) = commit_text(ctx, guarded, existing, proposal).await?;

        // A verified idempotent write still establishes the exact bytes
        // for later edits. Do not publish a change that never happened.
        let changed = existing.as_deref() != Some(content.as_bytes());
        let existed = existing.is_some();
        let before = existing
            .as_deref()
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        let kind = if existed {
            DiffKind::Modified
        } else {
            DiffKind::Created
        };
        let mut diff = LiveDiff::new();
        diff.file(&display, &before, &content, kind);

        let hash = blake3_hex(content.as_bytes());
        ctx.file_tracker.record(&resolved, &hash);
        if let Some((pages, guarded)) = receipt {
            pages
                .record_write(ctx, guarded, hash, &args.path, content.len())
                .await;
        }
        if changed {
            publish_diagnostics(ctx, &resolved).await;
        }

        let bytes_written = content.len();
        let content = if !changed {
            format!("Unchanged {display} ({bytes_written} bytes)")
        } else if existed {
            format!("Wrote {display} ({bytes_written} bytes)")
        } else {
            format!("Created {display} ({bytes_written} bytes)")
        };
        let summary = report.describe(content);
        let metadata = json!({
            "path": target,
            "bytes": bytes_written,
            "created": !existed,
            "changed": changed,
        });
        if !changed {
            return Ok(ToolOutput {
                metadata,
                ..ToolOutput::text(summary)
            });
        }
        Ok(diff.finish(summary, metadata))
    }
}
