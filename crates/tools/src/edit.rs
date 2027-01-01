//! Tiered text replacement tool (owned by T1.B1).
//!
//! Matching runs against the LF view of the file, so CRLF files can be edited
//! with strings written in `\n`. The tiers are tried in order:
//!
//! 1. **exact** — `old_string` occurs verbatim in the LF view;
//! 2. **typographic** — substring search with equivalent punctuation and spaces;
//! 3. **line-trimmed** — whole lines are compared after trimming leading and
//!    trailing whitespace and normalizing typographic quote/dash/space variants
//!    (`‘’‚‛`→`'`, `“”„‟`→`"`, `‐‑‒–—―−`→`-`, NBSP/en/em/thin spaces→` `);
//! 4. **block-anchor fuzzy** — a candidate block starts at a line matching the
//!    first non-empty line of `old_string`, spans the same number of lines, and
//!    ends on a line matching its last non-empty anchor (both anchors compared
//!    as in tier 2). The candidate is accepted only when its character-level
//!    similarity ([`similar::TextDiff::from_chars`] `.ratio()`) to `old_string`
//!    is at least [`BLOCK_ANCHOR_MIN_SIMILARITY`] (0.80).
//!
//! The first tier that finds candidates wins. If that tier finds more than one
//! candidate and `replace_all` is false the edit fails with an ambiguity error
//! and lower tiers are never consulted. `replace_all` replaces every candidate
//! found in the winning tier.
//!
//! In mixed LF/CRLF files, retained and updated lines keep their endings.
//! Insertions use the matched region's dominant ending or the file's for a
//! tie. Edits changing only carriage returns use exact bytes instead.
//! The BLAKE3 hash recorded by `read`/`write` is verified before
//! matching and refreshed after the write.

mod hints;
pub(crate) mod lines;
pub use hints::ReadPages;
mod matching;
pub(crate) use matching::fold as fold_punctuation;

use crate::file_io;
use std::path::PathBuf;

use async_trait::async_trait;
use matching::normalize_for_match;
use serde::Deserialize;
use serde_json::{json, Value};

use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::file_tracker::blake3_hex;
use crate::path_guard::guard_workspace_path;
use crate::read::publish_diagnostics;
use crate::write::{
    check_text_target, commit_text, display_path, resolve_without_context, DiffKind, LiveDiff,
};

/// Minimum character-level similarity for a block-anchor fuzzy candidate to be
/// accepted by tier 3 of [`EditTool`].
pub const BLOCK_ANCHOR_MIN_SIMILARITY: f32 = 0.8;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    path: String,
    #[serde(alias = "oldString")]
    old_string: String,
    #[serde(alias = "newString")]
    new_string: String,
    #[serde(default, alias = "replaceAll")]
    replace_all: Option<bool>,
}

/// Edits a file by replacing `old_string` with `new_string`.
///
/// Requires a prior `read` (or `write`) so the tracker holds a fresh hash:
/// missing tracker record → [`ToolError::ReadRequired`], hash mismatch →
/// [`ToolError::StaleFile`]. `old_string == new_string` and an empty
/// `old_string` are rejected with [`ToolError::InvalidInput`].
///
/// The mutating flow is: `ensure_writable` → `edit` permission check → read &
/// freshness check → three-tier match → snapshot → write → update tracker →
/// unified diff + LSP diagnostics. See the module docs for the matching tiers
/// and their similarity threshold.
#[derive(Debug, Clone, Default)]
pub struct EditTool {
    formatters: crate::formatter::Formatters,
    pages: Option<ReadPages>,
}

impl EditTool {
    /// Create the `edit` tool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Let failed edits identify lines on a page previously returned by the
    /// matching workspace reader. This does not grant read or edit permission.
    pub fn with_read_pages(mut self, pages: ReadPages) -> Self {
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
impl Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Edit a file by replacing `old_string` with `new_string` (they must differ and \
             `old_string` must not be empty). The file must have been read or written first; a \
             stale hash aborts the edit. Keep the original indentation and omit read line numbers. \
             The runner serializes edits to the same file. You can request independent, \
             non-overlapping edits together. If one depends on another, wait for the first \
             result. Matching tries exact text, equivalent punctuation, then line-trimmed lines \
             (ignoring surrounding whitespace and typographic quote/dash/space variants), then a \
             sufficiently similar block anchored on the first and last non-empty lines. By \
             default `old_string` must match exactly once; multiple matches fail unless \
             `replace_all` is true. Existing LF/CRLF line endings are preserved unless the \
             edit changes only carriage returns, which matches exact bytes. Returns a unified diff when it fits the preview limit.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File to edit"
                    },
                    "old_string": {
                        "type": "string",
                        "description": "Text to find and replace; omit any read line-number prefix"
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Replacement text; must differ from old_string"
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace every occurrence found in the winning match tier (default false)"
                    }
                },
                "required": ["path", "old_string", "new_string"],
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
        let args: EditArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        ctx.ensure_writable()?;
        if args.old_string == args.new_string {
            return Err(ToolError::InvalidInput(
                "No changes to apply: old_string and new_string are identical".to_owned(),
            ));
        }
        if args.old_string.is_empty() {
            return Err(ToolError::InvalidInput(
                "old_string must not be empty; use write to create or overwrite a file".to_owned(),
            ));
        }
        let replace_all = args.replace_all.unwrap_or(false);

        let guarded = guard_workspace_path(ctx, &args.path)?;
        let snapshot_path = guarded.snapshot_path();
        let resolved = guarded.logical.clone();
        let target = normalize_path(&resolved);
        let display = display_path(ctx, &resolved);
        if let Some(pages) = &self.pages {
            pages.preflight(ctx, &guarded, &args, &display).await?;
        }
        guarded
            .check_edit(
                ctx,
                crate::proposal::edit(&args.old_string, &args.new_string, replace_all),
            )
            .await?;

        check_text_target(ctx, &args.path, &guarded)?;
        let original = file_io::read(ctx, &guarded, file_io::FILE_LIMIT)
            .await?
            .ok_or_else(|| ToolError::NotFound(display.clone()))?;
        let record = ctx.file_tracker.get(&resolved);
        let mut hints = self
            .pages
            .as_ref()
            .zip(record.as_ref())
            .and_then(|(pages, record)| pages.for_edit(ctx, &guarded, &record.hash))
            .unwrap_or_default();
        // A long match or a repeated-line fallback must not occupy the
        // async executor. This worker never opens a file or takes a snapshot.
        let worker = ctx.cancel.child_token();
        let _stop = worker.clone().drop_guard();
        let (original, mut new_content, replacements, display) =
            tokio::task::spawn_blocking(move || {
                let source = std::str::from_utf8(&original).map_err(|_| {
                    ToolError::InvalidInput(format!(
                        "{display} is not valid UTF-8 text and cannot be edited"
                    ))
                })?;
                let Some(record) = record else {
                    return Err(ToolError::ReadRequired(display));
                };
                if record.hash != blake3_hex(source.as_bytes()) {
                    return Err(ToolError::StaleFile(format!(
                        "{display} changed since it was last read; re-read it before editing"
                    )));
                }

                let (next, count) = matching::replace_in_source(
                    source,
                    &args.old_string,
                    &args.new_string,
                    replace_all,
                    &display,
                    &worker,
                    &mut hints,
                )
                .map_err(|error| hints.explain(error, &worker))?;
                if next == source || source.strip_prefix('\u{feff}') == Some(next.as_str()) {
                    return Err(ToolError::InvalidInput(format!(
                        "No changes to apply: the edit leaves {display} unchanged"
                    )));
                }
                Ok((original, next, count, display))
            })
            .await
            .map_err(|_| ToolError::Other("Could not prepare the edit".into()))??;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        ctx.snapshots
            .snapshot(
                ctx.session_id,
                ctx.message_id,
                std::slice::from_ref(&snapshot_path),
            )
            .await
            .map_err(|error| ToolError::Snapshot(error.to_string()))?;

        let mut report = crate::formatter::Report::default();
        self.formatters
            .apply(ctx, &guarded, &mut new_content, &mut report)
            .await?;
        let (new_content, original) =
            commit_text(ctx, guarded, Some(original), new_content).await?;
        // The formatter may have restored the original bytes. The
        // transaction rechecked the target but skipped the identical write.
        if original.as_deref() == Some(new_content.as_bytes()) {
            return Err(ToolError::InvalidInput(format!(
                "No changes to apply: formatting leaves {display} unchanged"
            )));
        }
        let source = original
            .as_deref()
            .map(String::from_utf8_lossy)
            .unwrap_or_default();

        let hash = blake3_hex(new_content.as_bytes());
        ctx.file_tracker.record(&resolved, &hash);
        let mut diff = LiveDiff::new();
        diff.file(&display, &source, &new_content, DiffKind::Modified);
        publish_diagnostics(ctx, &resolved).await;

        let plural = if replacements == 1 { "" } else { "s" };
        Ok(diff.finish(
            report.describe(format!(
                "Edited {display} ({replacements} replacement{plural})"
            )),
            json!({
                "path": target,
                "replacements": replacements,
            }),
        ))
    }
}
