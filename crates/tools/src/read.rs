//! Line-numbered text file reader (owned by T1.B1) with T100 image reads and
//! T108 PDF text extraction.
//!
//! The agent receives consecutive, bounded pages of text or directory entries.
//! Direct callers can request raw numbered lines using [`ReadTool::new`]. A regular file whose leading
//! bytes sniff as an allowed tool-result image (`image/png`, `image/jpeg`,
//! `image/webp` or `image/gif`) is attached to the result as a
//! [`ToolResultImage`]. A regular file whose header sniffs as a PDF (`%PDF-`
//! within the first 1024 bytes) is parsed with the pinned `pdf-extract` crate
//! in a blocking task (panic-guarded, time-capped) and its text is returned
//! page by page (`--- Page N ---` separators), bounded by the T108 caps. Both
//! read through the same workspace containment and `read` permission as text.
//! Every other binary format stays unsupported (existing binary/UTF-8
//! rejection).

use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use opencode_core::event::AgentEvent;
use opencode_core::image::{
    encode_base64, image_mime_for_bytes, sanitize_image_name, validate_tool_result_image,
    ImageError, MAX_TOOL_RESULT_IMAGE_BYTES,
};
use opencode_core::message::ToolResultImage;
use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::path_guard::{guard_workspace_path, DenyFilter};

mod alternate;
mod budget;
mod columns;
pub mod instructions;
mod native_pdf;
mod page;
mod pdf;
mod source;
mod suggestions;
use pdf::{Continuation, PageRange};

/// Default line limit for direct callers of [`ReadTool::new`].
pub const DEFAULT_READ_LIMIT: usize = 2000;

/// Maximum bytes accepted for one image read (mirrors the T75 per-image cap).
pub const MAX_READ_IMAGE_BYTES: usize = MAX_TOOL_RESULT_IMAGE_BYTES;

/// Raw image sizes are checked in the error text as the T75 documented cap.
const MAX_READ_IMAGE_LABEL: &str = "4 MiB";

/// Maximum bytes accepted for one PDF read (bounded read; 32 MiB).
pub const MAX_READ_PDF_BYTES: usize = 32 * 1024 * 1024;

/// Maximum PDF pages extracted by one `read` call.
pub const MAX_READ_PDF_PAGES: usize = 200;

/// Maximum extracted characters returned from one PDF.
pub const MAX_READ_PDF_CHARS: usize = 200_000;

/// Wall-clock cap for PDF parsing + text extraction.
pub const PDF_EXTRACT_TIMEOUT: Duration = Duration::from_secs(15);

/// Raw PDF sizes are checked in the error text as the T108 documented cap.
const MAX_READ_PDF_LABEL: &str = "32 MiB";

/// PDF file header magic; the PDF spec allows it within the first 1024 bytes.
const PDF_MAGIC: &[u8] = b"%PDF-";
const PDF_MAGIC_SEARCH_BYTES: usize = 1024;

/// Longest parser error detail included in a clean malformed-PDF message.
const PDF_ERROR_DETAIL_CHARS: usize = 160;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    offset: Option<i64>,
    #[serde(default)]
    limit: Option<usize>,
    pages: Option<String>,
    page_char: Option<usize>,
    #[serde(default)]
    native_pdf: bool,
}

/// Reads a UTF-8 text file and prefixes every returned line with its 1-based
/// line number as `"{line_no}: {line}"`, or attaches an allowlisted image as
/// a tool-result image.
///
/// * `offset` is the 1-based first line to return (default `1`). The runtime
///   also accepts negative offsets for text and zero for the first directory entry.
/// * `limit` is the maximum number of lines requested (default [`DEFAULT_READ_LIMIT`]).
///   Agent results also fit the runner's byte and line budget.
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
/// * T108: a regular file whose first 1024 bytes contain `%PDF-` is parsed
///   with `pdf-extract` and its text is returned page by page. Each extracted
///   page is introduced by `--- Page N ---` (no line numbers); pages are
///   bounded to 200, extracted characters to 200000, the raw file to 32 MiB
///   and extraction to 15 s. `offset`/`limit` are accepted but ignored for
///   PDFs (the output says so). Use `pages` for a single page ("7"), an
///   inclusive range ("7-10"), or the remainder ("201-"). `page_char`
///   resumes at a 1-based character in the first requested page.
///   Encrypted/password-protected PDFs, malformed
///   or truncated PDFs, PDFs with no pages and PDFs with no extractable text
///   (for example scanned/image-only PDFs) are rejected with clear
///   [`ToolError::InvalidInput`] messages; OCR is not performed. A `.pdf`
///   file that does not start with `%PDF-` is rejected with a dedicated
///   "not a PDF" message. PDF reads do not touch the tracker or publish LSP
///   diagnostics (like image reads).
/// * Other binary files (NUL bytes), unsupported formats (for example BMP,
///   TIFF or archives) and non-UTF-8 files are rejected with
///   [`ToolError::InvalidInput`]; the tracker is not touched and nothing is
///   published.
/// * When an LSP client is configured, diagnostics for the file are fetched
///   after a successful text read and published as
///   [`AgentEvent::DiagnosticsUpdated`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadTool {
    agent_pages: bool,
}

impl ReadTool {
    /// File reader for direct callers that consume the full ToolOutput and metadata.
    pub fn new() -> Self {
        Self::default()
    }

    /// Use the runner's smaller output budget, expose directory pages and
    /// include continuation instructions in the text forwarded to the model.
    pub fn for_agent() -> Self {
        Self { agent_pages: true }
    }
}

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn definition(&self) -> ToolDefinition {
        let paging = if self.agent_pages {
            format!(
                "Directories list immediate entries. Use the next offset shown to continue. \
                 Negative offsets count back from EOF for text (-1 = last line). \
                 Text and directory pages fit {} lines and {} KiB including the continuation. \
                 Oversized individual lines are labeled and omitted.",
                opencode_core::agent::MAX_TOOL_OUTPUT_LINES,
                opencode_core::agent::MAX_TOOL_OUTPUT_BYTES / 1024,
            )
        } else {
            "Use offset and limit (default 2000) to page through large text files.".to_owned()
        };
        let mut definition = ToolDefinition::new(
            self.name(),
            format!("Read a file: text, images and PDFs. Text lines start with their 1-based \
             line number followed by `: `. The prefix is not part of the file content. {paging} PNG, JPEG, WebP and GIF images \
             are detected by their bytes and attached to the result as an image (whole image; \
             offset and limit are ignored, images are capped at 4 MiB). PDFs are detected by \
             their %PDF- header. Ordinary PDF reads return extracted text page by page with \
             `--- Page N ---` separators (no OCR; scanned/image-only, encrypted and malformed \
             PDFs are rejected; capped at 32 MiB, 200 pages, 200000 extracted characters and \
             15 seconds; offset and limit are ignored for PDFs). Use pages to select PDF pages \
             and follow the continuation shown for longer results. Other binary files, \
             unsupported image formats and non-UTF-8 files are rejected."),
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File to read (text, a PNG/JPEG/WebP/GIF image, or a PDF)"
                    },
                    "pages": {
                        "type": "string",
                        "description": "PDF only. 1-based page, inclusive range or open-ended range, e.g. 3, 3-7 or 201-. Up to 200 pages per call."
                    },
                    "page_char": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "PDF only. Resume an oversized page at this 1-based character in the first selected page. Requires pages."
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
        );
        if self.agent_pages {
            let fields = &mut definition.parameters["properties"];
            fields["path"]["description"] = json!("File or directory inside the workspace");
            fields["native_pdf"] = json!({
                "type":"boolean",
                "description":"Set true to inspect a scan or graphics by sending the entire PDF, including metadata, to this model for this turn only. Up to 4 MiB and 200 pages. Use only with path. Omit for ordinary text extraction."
            });
            fields["offset"] = json!({
                "type": "integer",
                "description": "First line or directory entry (1-based). Negative for text tails. Zero starts a directory at entry 1 and is invalid for files."
            });
            fields["limit"]["description"] =
                json!("Maximum lines or entries requested, subject to the page budget");
        }
        definition
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Read)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.execute_checked(args, ctx, None, None).await
    }
}

impl ReadTool {
    /// Workspace agents can request a character window on one text line.
    /// Slice only the redacted stream, never a prefix of the original bytes.
    pub async fn execute_for_agent(
        args: Value,
        ctx: &ToolContext,
        secrets: &dyn crate::env_secrets::EnvSecretProvider,
    ) -> Result<ToolOutput, ToolError> {
        Self::execute_tracking_pages(args, ctx, secrets, None).await
    }

    /// Remember only the range of complete text lines delivered to this
    /// session, so a subsequent failed edit can point back to that page.
    pub async fn execute_tracking_pages(
        mut args: Value,
        ctx: &ToolContext,
        secrets: &dyn crate::env_secrets::EnvSecretProvider,
        pages: Option<&crate::edit::ReadPages>,
    ) -> Result<ToolOutput, ToolError> {
        let column = if let Some(value) = args
            .as_object_mut()
            .and_then(|fields| fields.remove("column"))
        {
            let column: usize = serde_json::from_value(value).map_err(|error| {
                ToolError::InvalidArguments(format!("Invalid arguments: {error}"))
            })?;
            if column == 0
                || args.get("offset").is_none()
                || ["pages", "page_char", "native_pdf"]
                    .iter()
                    .any(|name| args.get(*name).is_some())
            {
                return Err(columns::invalid());
            }
            Some((column, secrets))
        } else {
            None
        };
        Self::for_agent()
            .execute_checked(args, ctx, column, pages)
            .await
    }

    async fn execute_checked(
        &self,
        args: Value,
        ctx: &ToolContext,
        column: Option<(usize, &dyn crate::env_secrets::EnvSecretProvider)>,
        read_pages: Option<&crate::edit::ReadPages>,
    ) -> Result<ToolOutput, ToolError> {
        if args.get("native_pdf") == Some(&Value::Bool(true))
            && (!self.agent_pages || !opencode_core::document::native_pdf_read(&args))
        {
            return Err(ToolError::InvalidInput("A native PDF read requires an agent and only path and native_pdf. For a page range, omit native_pdf.".into()));
        }
        // Never substitute any spelling in a request for document access.
        let ordinary = column.is_none()
            && !["native_pdf", "pages", "page_char"]
                .iter()
                .any(|field| args.get(*field).is_some());
        let args: ReadArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        let pages = PageRange::parse(args.pages.as_deref(), args.page_char)?;
        let offset = args.offset.unwrap_or(1);
        if column.is_some() && (offset == 0 || args.limit.is_some_and(|limit| limit != 1)) {
            return Err(columns::invalid());
        }
        let limit = args.limit.unwrap_or(DEFAULT_READ_LIMIT);
        if !self.agent_pages && offset <= 0 {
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
        let (mut guarded, first_directory) = if offset == 0 {
            let invalid = || {
                ToolError::InvalidInput(
                    "offset cannot be zero. Use 1 for the start or -1 for the last text line."
                        .into(),
                )
            };
            if !ordinary || args.path.replace('\\', "/").contains("://") {
                return Err(invalid());
            }
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let guarded = guard_workspace_path(ctx, &args.path).map_err(|_| invalid())?;
            let owner = page::first_directory(ctx, &guarded).ok_or_else(invalid)?;
            (guarded, Some(owner))
        } else {
            (guard_workspace_path(ctx, &args.path)?, None)
        };
        if args.native_pdf {
            guarded.check_document_read(ctx).await?;
        } else {
            guarded
                .check_permission(ctx, PermissionAction::Read)
                .await?;
        }
        let requested = normalize_path(&guarded.logical);

        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        // A target may have been replaced while approval was pending.
        if guard_workspace_path(ctx, &args.path)? != guarded {
            return Err(ToolError::InvalidInput(
                "Read target changed during approval".into(),
            ));
        }
        if DenyFilter::new(ctx, PermissionAction::Read)?.blocked(&guarded) {
            return Err(ToolError::PermissionDenied {
                action: PermissionAction::Read,
                target: requested,
            });
        }
        let mut notice = None;
        if self.agent_pages {
            // A zero-offset request must never fall through to a spelling
            // suggestion, file read or document when the target changes.
            let replaced = || ToolError::StaleFile("Directory changed. Read it again.".into());
            let kind = match tokio::fs::metadata(&guarded.canonical).await {
                Ok(kind) if first_directory.is_some() && !kind.is_dir() => return Err(replaced()),
                Ok(kind) => kind,
                Err(_) if first_directory.is_some() => return Err(replaced()),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let recover = ordinary && !has_pdf_extension(&guarded.logical);
                    let found = suggestions::missing(ctx, &guarded, &requested, recover).await?;
                    guarded = found.actual;
                    notice = Some(found.relative);
                    found.metadata
                }
                Err(e) => return Err(read_error(&requested, e)),
            };
            if kind.is_dir() {
                if column.is_some() {
                    return Err(columns::invalid());
                }
                if args.native_pdf {
                    return Err(native_pdf::not_pdf());
                }
                if pages.is_some() {
                    return Err(pdf_only());
                }
                let changed = || {
                    first_directory.as_ref().is_some_and(|owner| {
                        page::first_directory(ctx, &guarded).as_ref() != Some(owner)
                    })
                };
                if changed() {
                    return Err(replaced());
                }
                let output = page::directory(&guarded, &requested, offset, limit, ctx).await?;
                if guard_workspace_path(ctx, &args.path)? != guarded
                    || DenyFilter::new(ctx, PermissionAction::Read)?.blocked(&guarded)
                    || changed()
                {
                    return Err(replaced());
                }
                return Ok(output);
            }
            if !kind.is_file() {
                return Err(ToolError::InvalidInput(format!(
                    "Expected a regular file or directory: {requested}"
                )));
            }
        }

        let resolved = guarded.logical.clone();
        let target = normalize_path(&resolved);
        // Only the freshly approved path may be verified, tracked or returned.
        let input = if notice.is_some() {
            resolved
                .to_str()
                .ok_or_else(|| ToolError::NotFound(requested.clone()))?
        } else {
            &args.path
        };

        // Sniff only the header. Stream text from this same file handle so
        // hashing, validation and the displayed page all see the same bytes.
        use tokio::io::AsyncReadExt;
        let (source, mut file) = source::Source::open(ctx, &guarded, &target).await?;
        let mut bytes = Vec::new();
        (&mut file)
            .take(source.len().min(PDF_MAGIC_SEARCH_BYTES as u64))
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| read_error(&target, e))?;
        if notice.is_some() && is_pdf_bytes(&bytes) {
            return Err(ToolError::NotFound(requested));
        }
        if column.is_some()
            && (is_pdf_bytes(&bytes)
                || has_pdf_extension(&resolved)
                || image_mime_for_bytes(&bytes).is_some())
        {
            return Err(columns::invalid());
        }
        if args.native_pdf {
            let slot = source.pdf_slot(ctx, &guarded, input).await?;
            let output = native_pdf::read(file, bytes, &target, &ctx.cancel, slot).await?;
            source.verify(ctx, &guarded, input).await?;
            return Ok(output);
        }
        let page_requested = args.offset.is_some() || args.limit.is_some();
        if let Some(media_type) = image_mime_for_bytes(&bytes) {
            if pages.is_some() {
                return Err(pdf_only());
            }
            let mut reader = file.take((MAX_READ_IMAGE_BYTES + 1 - bytes.len()) as u64);
            tokio::select! {
                biased;
                _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
                result=reader.read_to_end(&mut bytes)=>result.map_err(|e|read_error(&target,e))?,
            };
            source.verify(ctx, &guarded, input).await?;
            return image_output(&resolved, &target, media_type, &bytes, page_requested);
        }
        if is_pdf_bytes(&bytes) {
            let limits = PdfLimits {
                pages,
                agent_budget: self.agent_pages,
                ..PdfLimits::default()
            };
            let slot = source.pdf_slot(ctx, &guarded, input).await?;
            let output = read_pdf(
                file,
                bytes,
                &target,
                page_requested,
                limits,
                &ctx.cancel,
                slot,
            )
            .await?;
            source.verify(ctx, &guarded, input).await?;
            return Ok(output);
        }
        if has_pdf_extension(&resolved) {
            return Err(pdf_not_pdf_error(&target));
        }
        if pages.is_some() {
            return Err(pdf_only());
        }
        let view = if let Some((from, secrets)) = column {
            let redactor = secrets
                .output_redactor(&[])
                .map_err(|_| ToolError::Other("Cannot prepare a text excerpt safely.".into()))?;
            page::View::Column(columns::Window::new(from, &redactor))
        } else if self.agent_pages {
            page::View::Agent
        } else {
            page::View::Direct
        };
        let (output, hash) = page::text(
            (file, source.len()),
            bytes,
            (&target, notice.as_deref()),
            offset,
            limit,
            view,
            &ctx.cancel,
        )
        .await?;
        source.verify(ctx, &guarded, input).await?;
        ctx.file_tracker.record(&resolved, &hash);
        publish_diagnostics(ctx, &resolved).await;
        if let Some(pages) = read_pages.filter(|_| ordinary && !ctx.cancel.is_cancelled()) {
            pages.record(ctx, guarded, hash, source.version(), &output);
        }
        Ok(output)
    }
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
        documents: Vec::new(),
        recordings: Vec::new(),
        images: vec![image],
    })
}

// ---------------------------------------------------------------------------
// T108 — bounded PDF text extraction
// ---------------------------------------------------------------------------

/// True when `bytes` carry the `%PDF-` header within the first 1024 bytes
/// (the PDF spec lets readers look that far; most files start with it).
fn is_pdf_bytes(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(PDF_MAGIC_SEARCH_BYTES)];
    head.windows(PDF_MAGIC.len())
        .any(|window| window == PDF_MAGIC)
}

/// True when the logical path claims a `.pdf` extension (case-insensitive).
fn has_pdf_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

fn pdf_only() -> ToolError {
    ToolError::InvalidInput("pages and page_char are available for PDFs only.".into())
}

fn pdf_not_pdf_error(target: &str) -> ToolError {
    ToolError::InvalidInput(format!(
        "{target} has a .pdf extension but is not a PDF (missing %PDF- header); read only \
         extracts text from files whose header is %PDF-"
    ))
}

fn pdf_too_large(target: &str, bytes: usize) -> ToolError {
    ToolError::InvalidInput(format!(
        "PDF is too large to read (max {MAX_READ_PDF_LABEL}): {target} is {bytes} bytes"
    ))
}

fn format_pdf_duration(duration: Duration) -> String {
    if duration.as_secs() > 0 {
        format!("{}s", duration.as_secs())
    } else {
        format!("{}ms", duration.as_millis())
    }
}

/// Bounded, panic-guarded extraction limits. Tests use smaller values; the
/// `read` tool uses the defaults plus the requested page range and output mode.
#[derive(Debug, Clone, Copy)]
struct PdfLimits {
    max_pages: usize,
    max_chars: usize,
    timeout: Duration,
    pages: Option<PageRange>,
    agent_budget: bool,
}

impl Default for PdfLimits {
    fn default() -> Self {
        Self {
            max_pages: MAX_READ_PDF_PAGES,
            max_chars: MAX_READ_PDF_CHARS,
            timeout: PDF_EXTRACT_TIMEOUT,
            pages: None,
            agent_budget: false,
        }
    }
}

/// One extracted page. `text` is `None` only when the page failed (panic or
/// extractor error); an empty page is `Some("")`.
#[derive(Debug)]
struct PdfPageSection {
    page_number: u32,
    text: Option<String>,
    failed: bool,
}

/// Result of a bounded extraction. `sections` holds pages in document order.
#[derive(Debug)]
struct PdfExtraction {
    total_pages: usize,
    pages_extracted: usize,
    pages_with_text: usize,
    pages_truncated: bool,
    char_limit_reached: bool,
    char_limit: usize,
    extracted_chars: usize,
    failed_pages: Vec<usize>,
    sections: Vec<PdfPageSection>,
    continuation: Option<Continuation>,
}

/// Clean failure categories for a PDF read.
#[derive(Debug)]
enum PdfFailure {
    Encrypted,
    NoPages,
    NoText,
    InvalidRange(String),
    Cancelled,
    Malformed(String),
    Timeout(Duration),
}

/// A `std::io::Write` sink that accepts at most `limit` Unicode scalar values
/// of extracted text. Once the cap is reached it records `hit` and returns an
/// error so `pdf-extract` stops walking the rest of the page; the partial
/// prefix already written stays valid UTF-8 (characters are never split).
struct CappedTextSink {
    buffer: String,
    chars: usize,
    limit: usize,
    hit: bool,
    skip: usize,
    started: bool,
}

impl CappedTextSink {
    fn new(limit: usize) -> Self {
        Self {
            buffer: String::new(),
            chars: 0,
            limit,
            hit: false,
            skip: 0,
            started: false,
        }
    }
}

impl Write for CappedTextSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let text = std::str::from_utf8(data).map_err(|_| {
            std::io::Error::new(ErrorKind::InvalidData, "PDF text was not valid UTF-8")
        })?;
        // Count from the first visible character, matching the text shown
        // to the agent. Skip earlier chunks without buffering them again.
        let mut text = text;
        if !self.started {
            text = text.trim_start();
            self.started = !text.is_empty();
        }
        if self.skip != 0 {
            let mut chars = text.chars();
            while self.skip > 0 && chars.next().is_some() {
                self.skip -= 1;
            }
            text = chars.as_str();
        }
        let count = text.chars().count();
        if self.chars.saturating_add(count) > self.limit {
            let room = self.limit.saturating_sub(self.chars);
            let partial: String = text.chars().take(room).collect();
            self.buffer.push_str(&partial);
            self.chars = self.limit;
            self.hit = true;
            return Err(std::io::Error::new(
                ErrorKind::WriteZero,
                "PDF extracted text cap reached",
            ));
        }
        self.buffer.push_str(text);
        self.chars = self.chars.saturating_add(count);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Trim + bound a third-party parser error for inclusion in a user-facing
/// message. Control characters are dropped and the detail is capped.
fn bounded_pdf_detail(detail: &str) -> String {
    let cleaned: String = detail
        .chars()
        .filter(|character| !character.is_control())
        .take(PDF_ERROR_DETAIL_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "unrecognized PDF structure".to_owned()
    } else {
        cleaned.to_owned()
    }
}

fn classify_pdf_load_error(error: pdf_extract::Error) -> PdfFailure {
    match error {
        pdf_extract::Error::InvalidPassword | pdf_extract::Error::Decryption(_) => {
            PdfFailure::Encrypted
        }
        other => PdfFailure::Malformed(bounded_pdf_detail(&other.to_string())),
    }
}

fn pdf_failure_error(target: &str, failure: PdfFailure) -> ToolError {
    match failure {
        PdfFailure::Encrypted => ToolError::InvalidInput(format!(
            "PDF is encrypted or password-protected and cannot be read: {target} (read does \
             not decrypt PDFs)"
        )),
        PdfFailure::InvalidRange(message) => ToolError::InvalidInput(message),
        PdfFailure::Cancelled => ToolError::Cancelled,
        PdfFailure::NoPages => ToolError::InvalidInput(format!("PDF has no pages: {target}")),
        PdfFailure::NoText => ToolError::InvalidInput(format!(
            "No extractable text found in PDF: {target} (the PDF may be a scanned or \
             image-only document; read does not perform OCR)"
        )),
        PdfFailure::Malformed(detail) => ToolError::InvalidInput(format!(
            "PDF could not be read (malformed or unsupported PDF): {target}: {detail}"
        )),
        PdfFailure::Timeout(timeout) => ToolError::InvalidInput(format!(
            "PDF text extraction timed out after {}: {target}",
            format_pdf_duration(timeout)
        )),
    }
}

/// Run the PDF extractor on a blocking thread behind a wall-clock timeout.
/// `spawn_blocking` keeps CPU-heavy parsing off the async runtime; the timeout
/// guarantees the tool call returns (a detached blocking parse may finish in
/// the background after a timeout).
async fn extract_pdf_guarded(
    bytes: Vec<u8>,
    limits: PdfLimits,
    cancel: &CancellationToken,
    slot: budget::PdfSlot,
) -> Result<PdfExtraction, PdfFailure> {
    // Blocking parsing cannot be forcefully stopped in the middle of a
    // page. A timeout or dropped future stops it at the next page boundary.
    let worker = cancel.child_token();
    let _stop = worker.clone().drop_guard();
    let task = slot.spawn(move || extract_pdf_blocking(&bytes, limits, &worker));
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(PdfFailure::Cancelled),
        result = await_pdf_task(task, limits.timeout) => result,
    }
}

/// Await a blocking PDF extraction task with a wall-clock budget. A timeout
/// returns [`PdfFailure::Timeout`] and drops the `JoinHandle` (the blocking
/// parse is detached); a panicking/cancelled join becomes a malformed-PDF
/// failure instead of an unwrap on the join result.
async fn await_pdf_task(
    task: tokio::task::JoinHandle<Result<PdfExtraction, PdfFailure>>,
    timeout: Duration,
) -> Result<PdfExtraction, PdfFailure> {
    match tokio::time::timeout(timeout, task).await {
        Err(_elapsed) => Err(PdfFailure::Timeout(timeout)),
        Ok(Err(join_error)) => {
            let detail = if join_error.is_panic() {
                "the PDF parser panicked while reading this file".to_owned()
            } else {
                bounded_pdf_detail(&join_error.to_string())
            };
            Err(PdfFailure::Malformed(detail))
        }
        Ok(Ok(result)) => result,
    }
}

/// Outer panic guard: `pdf-extract` has `unwrap`/`expect`/`panic!` sites on
/// malformed or unusual PDFs, so the whole parse runs inside `catch_unwind`
/// and panics become clean malformed-PDF failures.
fn extract_pdf_blocking(
    bytes: &[u8],
    limits: PdfLimits,
    cancel: &CancellationToken,
) -> Result<PdfExtraction, PdfFailure> {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        extract_pdf_inner(bytes, limits, cancel)
    }));
    match outcome {
        Ok(result) => result,
        Err(_) => Err(PdfFailure::Malformed(
            "the PDF parser panicked while reading this file".to_owned(),
        )),
    }
}

fn extract_pdf_inner(
    bytes: &[u8],
    limits: PdfLimits,
    cancel: &CancellationToken,
) -> Result<PdfExtraction, PdfFailure> {
    if cancel.is_cancelled() {
        return Err(PdfFailure::Cancelled);
    }
    let doc = pdf_extract::Document::load_mem(bytes).map_err(classify_pdf_load_error)?;
    // lopdf transparently decrypts PDFs that open with an empty user password
    // (owner-password-only encryption) and removes `/Encrypt`; `was_encrypted`
    // remembers that. User-password documents keep `/Encrypt`, so
    // `is_encrypted` is true. T108 rejects both rather than depending on
    // implicit decryption.
    if doc.is_encrypted() || doc.was_encrypted() {
        return Err(PdfFailure::Encrypted);
    }
    let page_ids = doc.get_pages();
    let total_pages = page_ids.len();
    if total_pages == 0 {
        return Err(PdfFailure::NoPages);
    }
    let first = limits.pages.map_or(1, |range| range.first);
    let end = limits
        .pages
        .and_then(|range| range.last)
        .unwrap_or(total_pages)
        .min(total_pages);
    if first > total_pages {
        return Err(PdfFailure::InvalidRange(format!(
            "PDF has {total_pages} pages. Requested page {first} is past the end."
        )));
    }
    let requested = end - first + 1;
    let page_limit = limits.max_pages.min(requested);
    let mut sections: Vec<PdfPageSection> = Vec::with_capacity(page_limit);
    let mut failed_pages: Vec<usize> = Vec::new();
    let mut extracted_chars = 0usize;
    let mut char_limit_reached = false;
    let mut budget = limits.agent_budget.then(pdf::Budget::new);
    let mut continuation = None;
    for page_number in page_ids.keys().copied().skip(first - 1).take(page_limit) {
        if cancel.is_cancelled() {
            return Err(PdfFailure::Cancelled);
        }
        let page = page_number as usize;
        let remaining = limits.max_chars.saturating_sub(extracted_chars);
        if remaining == 0 {
            char_limit_reached = true;
            continuation = Some(Continuation::new(page, end, 1));
            break;
        }
        let mut sink = CappedTextSink::new(remaining);
        let start = if page == first {
            limits.pages.map_or(1, |range| range.character)
        } else {
            1
        };
        sink.skip = start - 1;
        // Per-page panic guard: a page that panics in the extractor (for
        // example a page without `/MediaBox`) is reported as unreadable while
        // the other pages are still returned.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut output = pdf_extract::PlainTextOutput::new(&mut sink as &mut dyn Write);
            pdf_extract::output_doc_page(&doc, &mut output, page_number)
        }));
        let failed = match outcome {
            Ok(Ok(())) => false,
            // The text cap aborts the output device with an error; that is a
            // clean truncation, not a broken page.
            Ok(Err(_)) => !sink.hit,
            Err(_) => !sink.hit,
        };
        if start > 1 && !failed && sink.buffer.is_empty() {
            return Err(PdfFailure::InvalidRange(format!(
                "page_char is past the end of PDF page {page}."
            )));
        }
        let text = if failed {
            "[This page could not be extracted]"
        } else if sink.hit {
            sink.buffer.as_str()
        } else {
            sink.buffer.trim_end()
        };
        let cut = if let Some(budget) = &mut budget {
            let Some(cut) = budget.accept(text, sections.is_empty()) else {
                continuation = Some(Continuation::new(page, end, 1));
                break;
            };
            cut
        } else {
            text.len()
        };
        if failed {
            failed_pages.push(page);
        }
        let shown = &text[..cut];
        let chars = if failed { 0 } else { shown.chars().count() };
        extracted_chars += chars;
        sections.push(PdfPageSection {
            page_number,
            text: (!failed).then(|| shown.to_owned()),
            failed,
        });
        if cut < text.len() || sink.hit {
            char_limit_reached = sink.hit && cut == text.len();
            continuation = Some(Continuation::new(page, end, start.saturating_add(chars)));
            break;
        }
    }

    let pages_extracted = sections.len();
    let pages_with_text = sections
        .iter()
        .filter(|section| section.text.as_deref().is_some_and(|text| !text.is_empty()))
        .count();
    let pages_truncated = continuation.is_none() && requested > page_limit;
    if pages_truncated {
        continuation = Some(Continuation::new(first + page_limit, end, 1));
    }
    if extracted_chars == 0 && continuation.is_none() {
        if !failed_pages.is_empty() {
            return Err(PdfFailure::Malformed(format!(
                "no page text could be extracted ({} of {pages_extracted} page(s) unreadable)",
                failed_pages.len()
            )));
        }
        if first != 1 || end != total_pages {
            return Err(PdfFailure::InvalidRange(format!("No extractable text on PDF pages {first}-{end} of {total_pages}. The selection may be scanned or image-only. OCR is unavailable.")));
        }
        return Err(PdfFailure::NoText);
    }

    Ok(PdfExtraction {
        total_pages,
        pages_extracted,
        pages_with_text,
        pages_truncated,
        char_limit_reached,
        char_limit: limits.max_chars,
        extracted_chars,
        failed_pages,
        sections,
        continuation,
    })
}

/// Render the model-facing PDF text: one `--- Page N ---` block per extracted
/// page in document order, `[This page could not be extracted]` for a page
/// that failed, then explicit truncation / ignored-offset notes.
fn render_pdf_extraction(
    extraction: &PdfExtraction,
    page_requested: bool,
    range: Option<PageRange>,
) -> String {
    let mut content = String::new();
    for (index, section) in extraction.sections.iter().enumerate() {
        if index > 0 {
            content.push('\n');
        }
        content.push_str(&format!("--- Page {} ---\n", section.page_number));
        if section.failed {
            content.push_str("[This page could not be extracted]\n");
        } else if let Some(text) = &section.text {
            content.push_str(text);
            content.push('\n');
        }
    }
    let mut notes: Vec<String> = Vec::new();
    if let Some(range) = range {
        let last = range.first + extraction.pages_extracted - 1;
        notes.push(format!(
            "[PDF pages {}-{last} of {}]",
            range.first, extraction.total_pages
        ));
    } else if extraction.pages_truncated {
        notes.push(format!(
            "[PDF text truncated: only the first {} of {} pages were extracted]",
            extraction.pages_extracted, extraction.total_pages
        ));
    }
    if extraction.char_limit_reached {
        notes.push(format!(
            "[PDF text truncated at {} extracted characters; later text was not extracted]",
            extraction.char_limit
        ));
    }
    if page_requested {
        notes.push(
            "[offset and limit are ignored for PDFs; extracted text is returned page by page]"
                .to_owned(),
        );
    }
    if let Some(next) = &extraction.continuation {
        notes.push(next.hint());
    }
    for note in notes {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push('\n');
        content.push_str(&note);
        content.push('\n');
    }
    content
}

/// Read, validate and extract a PDF. The file is read at most
/// `MAX_READ_PDF_BYTES + 1` bytes; the tracker and LSP diagnostics are not
/// touched (mirrors image reads).
async fn read_pdf(
    file: tokio::fs::File,
    mut bytes: Vec<u8>,
    target: &str,
    page_requested: bool,
    limits: PdfLimits,
    cancel: &CancellationToken,
    slot: budget::PdfSlot,
) -> Result<ToolOutput, ToolError> {
    use tokio::io::AsyncReadExt;
    // Continue from the sniffed handle. Reopening a path after inspecting
    // the header could read a different file from the one authorized.
    let mut reader = file.take((MAX_READ_PDF_BYTES + 1 - bytes.len()) as u64);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(ToolError::Cancelled),
        result = reader.read_to_end(&mut bytes) => result.map_err(|error| read_error(target,error))?,
    };
    if bytes.len() > MAX_READ_PDF_BYTES {
        let actual = reader
            .get_ref()
            .metadata()
            .await
            .ok()
            .and_then(|meta| usize::try_from(meta.len()).ok())
            .unwrap_or(bytes.len());
        return Err(pdf_too_large(target, actual));
    }
    let extraction = extract_pdf_guarded(bytes, limits, cancel, slot)
        .await
        .map_err(|failure| pdf_failure_error(target, failure))?;
    let content = render_pdf_extraction(&extraction, page_requested, limits.pages);
    let truncated = extraction.continuation.is_some();
    let next = extraction.continuation.as_ref();
    let metadata = json!({
        "path": target,
        "pdf": true,
        "pages": extraction.total_pages,
        "first_page": extraction.sections.first().map(|s|s.page_number),
        "last_page": extraction.sections.last().map(|s|s.page_number),
        "next_pages": next.map(|c|&c.pages),
        "next_page_char": next.map(|c|c.character),
        "pages_extracted": extraction.pages_extracted,
        "pages_with_text": extraction.pages_with_text,
        "pages_failed": extraction.failed_pages,
        "extracted_chars": extraction.extracted_chars,
        "truncated": truncated,
        "offset_ignored": page_requested,
        "pages_limit": limits.max_pages,
        "chars_limit": limits.max_chars,
    });
    Ok(ToolOutput {
        content,
        diff: None,
        metadata,
        truncated,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    })
}

/// Fetch diagnostics for `path` when an LSP client is configured and publish
/// them as [`AgentEvent::DiagnosticsUpdated`]. A missing client is a no-op.
pub(crate) async fn publish_diagnostics(ctx: &ToolContext, path: &Path) {
    let Some(client) = &ctx.lsp_client else {
        return;
    };
    // A write-only approval does not override a read denial. Re-check the
    // logical path and physical aliases after a read or edit changed hands.
    let Ok(filter) = DenyFilter::new(ctx, PermissionAction::Read) else {
        return;
    };
    let Some(target) = path
        .to_str()
        .and_then(|path| guard_workspace_path(ctx, path).ok())
    else {
        return;
    };
    if filter.blocked(&target) || ctx.cancel.is_cancelled() {
        return;
    }
    // Diagnostics are optional even after a successful file transaction.
    // Stop should preserve the completed diff without waiting for the server.
    let diagnostics = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => return,
        result = client.diagnostics(path) => result,
    };
    ctx.events.publish(AgentEvent::DiagnosticsUpdated {
        session_id: ctx.session_id,
        path: normalize_path(path),
        diagnostics,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal valid one/multi-page PDF (Helvetica, uncompressed content) built
    /// in-test so the unit tests carry no binary fixtures.
    fn fixture_pdf(pages: &[&str]) -> Vec<u8> {
        let mut objects: Vec<Vec<u8>> = Vec::new();
        let page_count = pages.len();
        objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
        let kids = (0..page_count)
            .map(|index| format!("{} 0 R", 4 + index * 2))
            .collect::<Vec<_>>()
            .join(" ");
        objects.push(format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>").into_bytes());
        objects.push(
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
        );
        for (index, page) in pages.iter().enumerate() {
            let page_id = 4 + index * 2;
            let content_id = page_id + 1;
            objects.push(
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
                )
                .into_bytes(),
            );
            let mut stream = String::from("BT /F1 12 Tf 1 0 0 1 72 720 Tm ");
            for line in page.split('\n') {
                let escaped = line
                    .replace('\\', "\\\\")
                    .replace('(', "\\(")
                    .replace(')', "\\)");
                stream.push_str(&format!("({escaped}) Tj 0 -16 Td "));
            }
            stream.push_str("ET");
            let stream_bytes = stream.into_bytes();
            let mut object = format!("<< /Length {} >>\nstream\n", stream_bytes.len()).into_bytes();
            object.extend_from_slice(&stream_bytes);
            object.extend_from_slice(b"\nendstream");
            objects.push(object);
        }
        let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
        let mut offsets: Vec<usize> = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            out.extend_from_slice(object);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        let size = objects.len() + 1;
        out.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        );
        out
    }

    #[test]
    fn pdf_magic_is_detected_within_the_first_kib_and_not_in_plain_text() {
        assert!(is_pdf_bytes(b"%PDF-1.7\n"));
        let mut prefixed = vec![b' '; 100];
        prefixed.extend_from_slice(b"%PDF-1.4\n");
        assert!(is_pdf_bytes(&prefixed));
        let mut too_far = vec![b' '; PDF_MAGIC_SEARCH_BYTES];
        too_far.extend_from_slice(b"%PDF-1.4\n");
        assert!(!is_pdf_bytes(&too_far));
        assert!(!is_pdf_bytes(b"plain text without a PDF header"));
        assert!(!is_pdf_bytes(b"%PDF"));
        assert!(!is_pdf_bytes(b""));
        assert!(has_pdf_extension(Path::new("a/b/Report.PDF")));
        assert!(!has_pdf_extension(Path::new("a/b/report.txt")));
    }

    #[test]
    fn capped_text_sink_stops_at_the_character_cap_and_keeps_multibyte_text_valid() {
        let mut sink = CappedTextSink::new(5);
        assert!(sink.write(b"abc").is_ok());
        assert!(sink.write("d\u{00e9}f".as_bytes()).is_err());
        assert!(sink.hit);
        assert_eq!(sink.buffer, "abcd\u{00e9}");
        assert_eq!(sink.buffer.chars().count(), 5);
        assert!(std::str::from_utf8(sink.buffer.as_bytes()).is_ok());
        // A fresh sink with a zero cap rejects the first non-empty write
        // without storing partial data.
        let mut empty = CappedTextSink::new(0);
        assert!(empty.write(b"x").is_err());
        assert!(empty.hit);
        assert!(empty.buffer.is_empty());
    }

    #[tokio::test]
    async fn pdf_extraction_timeout_is_reported_as_a_clean_failure() {
        // The extraction path awaits its blocking task through `await_pdf_task`;
        // feed it a blocking task that is deterministically slower than the
        // budget (no dependence on parser speed or timer granularity).
        let task = tokio::task::spawn_blocking(|| {
            std::thread::sleep(Duration::from_millis(80));
            Ok::<PdfExtraction, PdfFailure>(PdfExtraction {
                total_pages: 1,
                pages_extracted: 1,
                pages_with_text: 0,
                pages_truncated: false,
                char_limit_reached: false,
                char_limit: 1_000,
                extracted_chars: 0,
                failed_pages: Vec::new(),
                sections: Vec::new(),
                continuation: None,
            })
        });
        let failure = await_pdf_task(task, Duration::from_millis(5))
            .await
            .expect_err("the 5 ms budget expires before the 80 ms blocking task finishes");
        assert!(matches!(failure, PdfFailure::Timeout(_)), "{failure:?}");
        let message = pdf_failure_error("report.pdf", failure).to_string();
        assert!(message.contains("timed out after"), "{message}");
        assert!(message.contains("report.pdf"), "{message}");

        // The production entry point still parses a real PDF inside its budget
        // and maps the same limits (pages/chars/timeout).
        let bytes = fixture_pdf(&["T108_TIMEOUT_MARKER", "second page"]);
        let limits = PdfLimits {
            max_pages: 10,
            max_chars: 1_000,
            timeout: Duration::from_secs(10),
            ..PdfLimits::default()
        };
        let cancel = CancellationToken::new();
        let slot = budget::PdfSlot::reserve(&cancel).await.unwrap();
        let extraction = extract_pdf_guarded(bytes, limits, &cancel, slot)
            .await
            .expect("a valid PDF completes inside the budget");
        assert_eq!(extraction.pages_extracted, 2);
        assert!(extraction.extracted_chars > 0);
    }
}
