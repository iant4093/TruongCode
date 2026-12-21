//! File write tool (owned by T1.B1).
//!
//! This module also hosts the small diff/path helpers shared by the mutating
//! file tools (`edit` and `apply_patch`), so they render exactly the same
//! unified-diff shape.

use std::io::{ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use similar::TextDiff;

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

/// Render a unified diff for one file with `/`-normalized `a/` / `b/` labels.
///
/// New files diff against `/dev/null`; deleted files diff to `/dev/null`.
/// Creation/deletion of an empty file still emits a header-only section so the
/// diff is parseable by `apply_patch`.
pub(crate) fn render_unified_diff(
    display: &str,
    before: &str,
    after: &str,
    kind: DiffKind,
) -> String {
    let (old_label, new_label) = match kind {
        DiffKind::Created => ("/dev/null".to_owned(), format!("b/{display}")),
        DiffKind::Deleted => (format!("a/{display}"), "/dev/null".to_owned()),
        DiffKind::Modified => (format!("a/{display}"), format!("b/{display}")),
    };
    let diff = TextDiff::from_lines(before, after)
        .unified_diff()
        .context_radius(3)
        .header(&old_label, &new_label)
        .to_string();
    if diff.is_empty() && kind != DiffKind::Modified {
        return format!("--- {old_label}\n+++ {new_label}\n");
    }
    diff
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

/// Commit against the bytes used to prepare the diff. A new file requires
/// exclusive creation. For an overwrite verify the opened handle and use
/// that same handle to truncate and write, preserving permissions and links.
pub(crate) async fn commit_text(
    ctx: &ToolContext,
    input: String,
    target: GuardedPath,
    before: Option<&[u8]>,
    mut next: String,
) -> Result<String, ToolError> {
    if before.is_some_and(|bytes| bytes.starts_with(b"\xef\xbb\xbf"))
        && !next.starts_with('\u{feff}')
    {
        next.insert(0, '\u{feff}');
    }
    let ctx = ctx.clone();
    let expected = before.map(blake3::hash);
    tokio::task::spawn_blocking(move || {
        let display = display_path(&ctx, &target.logical);
        let io =
            |error: std::io::Error| ToolError::Io(format!("failed to write {display}: {error}"));
        let stale = || {
            ToolError::StaleFile(format!(
                "{display} changed during the operation; re-read it before writing"
            ))
        };
        check_text_target(&ctx, &input, &target)?;
        if expected.is_none() {
            if let Some(parent) = target.canonical.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
                check_text_target(&ctx, &input, &target)?;
            }
        }
        let mut options = std::fs::OpenOptions::new();
        options
            .read(expected.is_some())
            .write(true)
            .create_new(expected.is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options
            .open(&target.canonical)
            .map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists | ErrorKind::NotFound => stale(),
                _ => io(error),
            })?;
        if let Some(expected) = expected {
            if !file.metadata().map_err(io)?.is_file()
                || blake3::Hasher::new()
                    .update_reader(&mut file)
                    .map_err(io)?
                    .finalize()
                    != expected
            {
                return Err(stale());
            }
            check_text_target(&ctx, &input, &target)?;
            file.rewind().map_err(io)?;
            file.set_len(0).map_err(io)?;
        }
        file.write_all(next.as_bytes()).map_err(io)?;
        Ok(next)
    })
    .await
    .map_err(|error| ToolError::Other(format!("file write task failed: {error}")))?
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
/// returned in [`ToolOutput::diff`], the new BLAKE3 hash is recorded, and LSP
/// diagnostics are fetched and published when a client is configured.
#[derive(Debug, Clone, Default)]
pub struct WriteTool {
    formatters: crate::formatter::Formatters,
}

impl WriteTool {
    /// Create the `write` tool.
    pub fn new() -> Self {
        Self::default()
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

        let existing = match tokio::fs::read(&guarded.canonical).await {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => {
                return Err(ToolError::Io(format!("failed to read {display}: {error}")));
            }
        };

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
        let content = commit_text(ctx, args.path, guarded, existing.as_deref(), proposal).await?;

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
        let diff = render_unified_diff(&display, &before, &content, kind);

        let hash = blake3_hex(content.as_bytes());
        ctx.file_tracker.record(&resolved, &hash);
        publish_diagnostics(ctx, &resolved).await;

        let bytes_written = content.len();
        let content = if existed {
            format!("Wrote {display} ({bytes_written} bytes)")
        } else {
            format!("Created {display} ({bytes_written} bytes)")
        };
        Ok(ToolOutput {
            content: report.describe(content),
            diff: Some(diff),
            metadata: json!({
                "path": target,
                "bytes": bytes_written,
                "created": !existed,
            }),
            truncated: false,
            images: Vec::new(),
        })
    }
}
