//! Line-numbered text file reader (owned by T1.B1) with T100 image reads and
//! T108 PDF text extraction.
//!
//! `read` returns UTF-8 text exactly as before. A regular file whose leading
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
/// * T108: a regular file whose first 1024 bytes contain `%PDF-` is parsed
///   with `pdf-extract` and its text is returned page by page. Each extracted
///   page is introduced by `--- Page N ---` (no line numbers); pages are
///   bounded to 200, extracted characters to 200000, the raw file to 32 MiB
///   and extraction to 15 s. `offset`/`limit` are accepted but ignored for
///   PDFs (the output says so). Encrypted/password-protected PDFs, malformed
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
            "Read a file: text, images and PDFs. Each text output line is prefixed with \
             its 1-based line number as `{line_no}: {line}`; the prefix is not part of the file \
             content. Use offset (1-based starting line, default 1) and limit (maximum lines, \
             default 2000) to page through large text files. PNG, JPEG, WebP and GIF images \
             are detected by their bytes and attached to the result as an image (whole image; \
             offset and limit are ignored, images are capped at 4 MiB). PDFs are detected by \
             their %PDF- header and their extracted text is returned page by page with \
             `--- Page N ---` separators (no OCR; scanned/image-only, encrypted and malformed \
             PDFs are rejected; capped at 32 MiB, 200 pages, 200000 extracted characters and \
             15 seconds; offset and limit are ignored for PDFs). Other binary files, \
             unsupported image formats and non-UTF-8 files are rejected.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File to read (text, a PNG/JPEG/WebP/GIF image, or a PDF)"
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
        let page_requested = args.offset.is_some() || args.limit.is_some();
        if let Some(media_type) = image_mime_for_bytes(&bytes) {
            return image_output(&resolved, &target, media_type, &bytes, page_requested);
        }
        if is_pdf_bytes(&bytes) {
            return read_pdf(&read_path, &target, page_requested).await;
        }
        if has_pdf_extension(&resolved) {
            return Err(pdf_not_pdf_error(&target));
        }
        if bytes.len() > MAX_READ_IMAGE_BYTES {
            bytes = tokio::fs::read(&read_path)
                .await
                .map_err(|error| read_error(&target, error))?;
            // Re-sniff the full bytes: a file that became an image or a PDF
            // between the bounded read and this one must not be rejected as
            // binary.
            if let Some(media_type) = image_mime_for_bytes(&bytes) {
                return image_output(&resolved, &target, media_type, &bytes, page_requested);
            }
            if is_pdf_bytes(&bytes) {
                return read_pdf(&read_path, &target, page_requested).await;
            }
            if has_pdf_extension(&resolved) {
                return Err(pdf_not_pdf_error(&target));
            }
        }
        if bytes.contains(&0) {
            return Err(ToolError::InvalidInput(format!(
                "{target} is a binary file (contains NUL bytes); read supports UTF-8 text, \
                 PNG, JPEG, WebP or GIF images, and PDFs only"
            )));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            ToolError::InvalidInput(format!(
                "{target} is not valid UTF-8 text; read supports UTF-8 text, PNG, JPEG, WebP \
                 or GIF images, and PDFs only"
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
/// `read` tool always uses [`PdfLimits::default`].
#[derive(Debug, Clone, Copy)]
struct PdfLimits {
    max_pages: usize,
    max_chars: usize,
    timeout: Duration,
}

impl Default for PdfLimits {
    fn default() -> Self {
        Self {
            max_pages: MAX_READ_PDF_PAGES,
            max_chars: MAX_READ_PDF_CHARS,
            timeout: PDF_EXTRACT_TIMEOUT,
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
}

/// Clean failure categories for a PDF read.
#[derive(Debug)]
enum PdfFailure {
    Encrypted,
    NoPages,
    NoText,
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
}

impl CappedTextSink {
    fn new(limit: usize) -> Self {
        Self {
            buffer: String::new(),
            chars: 0,
            limit,
            hit: false,
        }
    }
}

impl Write for CappedTextSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let text = std::str::from_utf8(data).map_err(|_| {
            std::io::Error::new(ErrorKind::InvalidData, "PDF text was not valid UTF-8")
        })?;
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
) -> Result<PdfExtraction, PdfFailure> {
    let task = tokio::task::spawn_blocking(move || extract_pdf_blocking(&bytes, limits));
    await_pdf_task(task, limits.timeout).await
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
fn extract_pdf_blocking(bytes: &[u8], limits: PdfLimits) -> Result<PdfExtraction, PdfFailure> {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        extract_pdf_inner(bytes, limits)
    }));
    match outcome {
        Ok(result) => result,
        Err(_) => Err(PdfFailure::Malformed(
            "the PDF parser panicked while reading this file".to_owned(),
        )),
    }
}

fn extract_pdf_inner(bytes: &[u8], limits: PdfLimits) -> Result<PdfExtraction, PdfFailure> {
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
    let page_limit = limits.max_pages.min(total_pages);
    let page_numbers: Vec<u32> = page_ids.keys().copied().take(page_limit).collect();
    let mut sections: Vec<PdfPageSection> = Vec::with_capacity(page_numbers.len());
    let mut failed_pages: Vec<usize> = Vec::new();
    let mut extracted_chars = 0usize;
    let mut char_limit_reached = false;

    for page_number in page_numbers {
        let remaining = limits.max_chars.saturating_sub(extracted_chars);
        if remaining == 0 {
            char_limit_reached = true;
            break;
        }
        let mut sink = CappedTextSink::new(remaining);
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
        if failed {
            failed_pages.push(page_number as usize);
            sections.push(PdfPageSection {
                page_number,
                text: None,
                failed: true,
            });
            continue;
        }
        let text = sink.buffer.trim().to_owned();
        extracted_chars = extracted_chars.saturating_add(text.chars().count());
        char_limit_reached = sink.hit;
        sections.push(PdfPageSection {
            page_number,
            text: Some(text),
            failed: false,
        });
        if char_limit_reached {
            break;
        }
    }

    let pages_extracted = sections.len();
    let pages_with_text = sections
        .iter()
        .filter(|section| section.text.as_deref().is_some_and(|text| !text.is_empty()))
        .count();
    if extracted_chars == 0 {
        if !failed_pages.is_empty() {
            return Err(PdfFailure::Malformed(format!(
                "no page text could be extracted ({} of {pages_extracted} page(s) unreadable)",
                failed_pages.len()
            )));
        }
        return Err(PdfFailure::NoText);
    }
    let pages_truncated = total_pages > limits.max_pages && pages_extracted == limits.max_pages;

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
    })
}

/// Render the model-facing PDF text: one `--- Page N ---` block per extracted
/// page in document order, `[This page could not be extracted]` for a page
/// that failed, then explicit truncation / ignored-offset notes.
fn render_pdf_extraction(extraction: &PdfExtraction, page_requested: bool) -> String {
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
    if extraction.pages_truncated {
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
    read_path: &Path,
    target: &str,
    page_requested: bool,
) -> Result<ToolOutput, ToolError> {
    let bytes = read_bounded(read_path, MAX_READ_PDF_BYTES)
        .await
        .map_err(|error| read_error(target, error))?;
    if bytes.len() > MAX_READ_PDF_BYTES {
        let actual = match tokio::fs::metadata(read_path).await {
            Ok(metadata) => usize::try_from(metadata.len()).unwrap_or(bytes.len()),
            Err(_) => bytes.len(),
        };
        return Err(pdf_too_large(target, actual));
    }
    if !is_pdf_bytes(&bytes) {
        return Err(pdf_not_pdf_error(target));
    }
    let limits = PdfLimits::default();
    let extraction = extract_pdf_guarded(bytes, limits)
        .await
        .map_err(|failure| pdf_failure_error(target, failure))?;
    let content = render_pdf_extraction(&extraction, page_requested);
    let truncated = extraction.pages_truncated || extraction.char_limit_reached;
    let metadata = json!({
        "path": target,
        "pdf": true,
        "pages": extraction.total_pages,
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
        images: Vec::new(),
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
        };
        let extraction = extract_pdf_guarded(bytes, limits)
            .await
            .expect("a valid PDF completes inside the budget");
        assert_eq!(extraction.pages_extracted, 2);
        assert!(extraction.extracted_chars > 0);
    }
}
