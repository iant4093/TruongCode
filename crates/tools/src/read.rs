//! Line-numbered text file reader (owned by T1.B1) with T100 image reads.
//!
//! `read` returns UTF-8 text exactly as before. In addition, a regular file
//! whose leading bytes sniff as an allowed tool-result image (`image/png`,
//! `image/jpeg`, `image/webp` or `image/gif`) is attached to the result as a
//! [`ToolResultImage`] and the text output names the image instead of the
//! line-numbered contents. The same workspace containment, `read` permission
//! and T75 image validation/caps apply to image reads. PDFs and every other
//! binary format stay unsupported (existing binary/UTF-8 rejection).

use std::io::ErrorKind;
use std::path::Path;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use opencode_core::event::AgentEvent;
use opencode_core::image::{
    encode_base64, image_mime_for_bytes, sanitize_image_name, validate_tool_result_image,
    ImageError, MAX_TOOL_RESULT_IMAGE_BYTES,
};
use opencode_core::message::ToolResultImage;
use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::file_tracker::blake3_hex;
use crate::path_guard::guard_workspace_path;

/// Default (and documented) maximum number of lines returned by [`ReadTool`].
pub const DEFAULT_READ_LIMIT: usize = 2000;

/// Maximum bytes accepted for one image read (mirrors the T75 per-image cap).
pub const MAX_READ_IMAGE_BYTES: usize = MAX_TOOL_RESULT_IMAGE_BYTES;

/// Raw image sizes are checked in the error text as the T75 documented cap.
const MAX_READ_IMAGE_LABEL: &str = "4 MiB";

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
/// line number as `"{line_no}: {line}"`, or attaches an allowlisted image as
/// a tool-result image.
///
/// * `offset` is the 1-based first line to return (default `1`).
/// * `limit` is the maximum number of lines to return (default and documented
///   cap [`DEFAULT_READ_LIMIT`] = 2000).
/// * A successful read records the BLAKE3 hex digest of the raw file bytes in
///   the session [`opencode_core::FileTracker`], so a later `edit` can verify
///   freshness.
/// * T100: a regular file whose leading bytes carry a PNG, JPEG, WebP or GIF
///   signature is validated with the shared T75 image rules
///   ([`opencode_core::image`]) and returned as a `ToolResultImage` named after
///   the basename, with text output
///   `Read image successfully: <target> (<mime>, <bytes> bytes)`. Images are
///   read whole; `offset`/`limit` are accepted but ignored for images (the
///   output says so). Files larger than 4 MiB are rejected before the full
///   bytes are loaded. Image reads do not touch the file tracker or publish
///   LSP diagnostics (a text `edit` still requires a text `read` first).
/// * Other binary files (NUL bytes), unsupported formats (for example PDFs,
///   BMP, SVG or archives) and non-UTF-8 files are rejected with
///   [`ToolError::InvalidInput`]; the tracker is not touched and nothing is
///   published.
/// * When an LSP client is configured, diagnostics for the file are fetched
///   after a successful text read and published as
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
            "Read a file: text and images. Each text output line is prefixed with \
             its 1-based line number as `{line_no}: {line}`; the prefix is not part of the file \
             content. Use offset (1-based starting line, default 1) and limit (maximum lines, \
             default 2000) to page through large text files. PNG, JPEG, WebP and GIF images \
             are detected by their bytes and attached to the result as an image (whole image; \
             offset and limit are ignored, images are capped at 4 MiB). Other binary files \
             (including PDFs), unsupported image formats and non-UTF-8 files are rejected.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File to read (text or a PNG/JPEG/WebP/GIF image)"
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

        // Read at most 4 MiB + 1 bytes first so a huge image never gets loaded
        // into memory just to discover it exceeds the tool-result image cap.
        // For files within the cap this is the complete file (one read, as
        // before); larger non-image files fall through to the unchanged full
        // text read below.
        let mut bytes = read_bounded(&read_path, MAX_READ_IMAGE_BYTES)
            .await
            .map_err(|error| read_error(&target, error))?;
        if let Some(media_type) = image_mime_for_bytes(&bytes) {
            return image_output(
                &resolved,
                &target,
                media_type,
                &bytes,
                args.offset.is_some() || args.limit.is_some(),
            );
        }
        if bytes.len() > MAX_READ_IMAGE_BYTES {
            bytes = tokio::fs::read(&read_path)
                .await
                .map_err(|error| read_error(&target, error))?;
            // Re-sniff the full bytes: a file that became an image between the
            // bounded read and this one must not be rejected as binary.
            if let Some(media_type) = image_mime_for_bytes(&bytes) {
                return image_output(
                    &resolved,
                    &target,
                    media_type,
                    &bytes,
                    args.offset.is_some() || args.limit.is_some(),
                );
            }
        }
        if bytes.contains(&0) {
            return Err(ToolError::InvalidInput(format!(
                "{target} is a binary file (contains NUL bytes); read supports UTF-8 text and \
                 PNG, JPEG, WebP or GIF images only"
            )));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            ToolError::InvalidInput(format!(
                "{target} is not valid UTF-8 text; read supports UTF-8 text and PNG, JPEG, \
                 WebP or GIF images only"
            ))
        })?;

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

/// Read at most `limit + 1` bytes from `path` (opening it through the same OS
/// error semantics as [`tokio::fs::read`], including "is a directory" errors).
async fn read_bounded(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;

    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    Ok(bytes)
}

fn read_error(target: &str, error: std::io::Error) -> ToolError {
    if error.kind() == ErrorKind::NotFound {
        ToolError::NotFound(target.to_owned())
    } else {
        ToolError::Io(format!("failed to read {target}: {error}"))
    }
}

fn image_too_large(target: &str, bytes: usize) -> ToolError {
    ToolError::InvalidInput(format!(
        "Image is too large to read (max {MAX_READ_IMAGE_LABEL}): {target} is {bytes} bytes"
    ))
}

/// Validate a sniffed image through the shared T75 rules and build the image
/// [`ToolOutput`]. Never touches the tracker or publishes diagnostics.
fn image_output(
    resolved: &Path,
    target: &str,
    media_type: &'static str,
    bytes: &[u8],
    page_requested: bool,
) -> Result<ToolOutput, ToolError> {
    if bytes.is_empty() {
        return Err(ToolError::InvalidInput(format!("Image is empty: {target}")));
    }
    if bytes.len() > MAX_READ_IMAGE_BYTES {
        return Err(image_too_large(target, bytes.len()));
    }
    let name = sanitize_image_name(resolved.file_name().and_then(|value| value.to_str()));
    let candidate = ToolResultImage::new(media_type, encode_base64(bytes), name);
    let (image, decoded_bytes) =
        validate_tool_result_image(&candidate).map_err(|error| match error {
            ImageError::TooLarge => image_too_large(target, bytes.len()),
            ImageError::Empty => ToolError::InvalidInput(format!("Image is empty: {target}")),
            other => {
                ToolError::InvalidInput(format!("Image could not be read ({other}): {target}"))
            }
        })?;

    let mut content = format!(
        "Read image successfully: {target} ({}, {decoded_bytes} bytes)",
        image.media_type
    );
    let metadata = json!({
        "path": target,
        "image": true,
        "media_type": image.media_type,
        "bytes": decoded_bytes,
        "offset_ignored": page_requested,
    });
    if page_requested {
        content.push_str(
            "\n[offset and limit are ignored for images; the whole image is attached as a \
             tool-result image]",
        );
    }

    Ok(ToolOutput {
        content,
        diff: None,
        metadata,
        truncated: false,
        images: vec![image],
    })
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
