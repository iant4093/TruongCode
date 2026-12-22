//! Session export / import for the CLI (T20 / T58 wire format).
//!
//! The export payload is the same deterministic `SessionExport` JSON the
//! desktop host writes (T20): `{ session, workspace_path, messages }`, with
//! message parts in the frozen [`MessagePart`] JSON. No `exported_at`
//! timestamp is included, so exporting an unchanged session twice yields
//! byte-identical output.
//!
//! An explicit `--sanitize` produces a separate, non-importable structural
//! summary. It retains mode, message order, roles and part kinds only.
//!
//! Import is deliberately **new-session-only** and mirrors the T58 desktop
//! rules for the parts a terminal host can enforce without a webview:
//!
//! * the imported session always gets a fresh UUID and belongs to the
//!   **current workspace** (the source `workspace_path` is ignored);
//! * every message gets a fresh UUID and is appended in export order;
//!   `compaction.compacted_up_to_message_id` pointers are remapped to the new
//!   ids when the target is part of the export (unknown pointers stay as-is);
//!   all other parts round-trip verbatim — text, reasoning + signature, tool
//!   calls/results, inline images, PDF documents and step metadata;
//! * message `created_at` timestamps are preserved (missing → now); the new
//!   session row uses `now` so it lands at the top of recent sessions;
//! * the exported title is sanitized (control characters → spaces, whitespace
//!   collapsed, capped at [`TITLE_MAX_CHARS`]); an empty title becomes
//!   `"Imported session"`. The exported `mode` is used when it parses as a
//!   valid mode, otherwise `build`. The exported `model_id` is used only when
//!   it resolves in the current catalog **and** its provider has a usable key
//!   (env or `auth.toml`); otherwise the configured current model is used;
//! * everything is validated **before** any row is created, and a failure while
//!   writing messages deletes the partial session (cascade), so invalid input
//!   never leaves a half-imported thread behind;
//! * image and PDF parts are validated with the attachment/import rules: only
//!   PNG, JPEG, WebP or GIF images (strict base64, magic bytes must match the
//!   declared MIME, ≤ 4 images per message, ≤ 8 MiB each and ≤ 16 MiB total)
//!   and `application/pdf` documents only (strict base64, `%PDF-` magic in the
//!   leading 1024 bytes, ≤ 16 MiB each), with ≤ 8 attachments total and
//!   ≤ 20 MiB combined per message; ≤ 4 tool-result images with the core
//!   4 MiB / 8 MiB caps; display names are reduced to sanitized basenames
//!   (PDF names fall back to `document.pdf`). Attachment bytes are inline and
//!   never reference workspace paths, so an import cannot read or write
//!   arbitrary files.
//!
//! Caps: [`MAX_SESSION_IMPORT_BYTES`] (32 MiB, aligned with the T20 export
//! writer), up to [`MAX_IMPORT_MESSAGES`] messages, [`MAX_IMPORT_PARTS_PER_MESSAGE`]
//! parts per message and [`MAX_IMPORT_TOTAL_PARTS`] parts in total. Unknown
//! JSON fields are ignored so future exports stay readable.
//!
//! The CLI accepts any readable `.json` path (relative to the current
//! directory or absolute); it never writes to the source file. No path from
//! the export is ever written to disk.

mod opencode;
pub use opencode::{parse_opencode_media, parse_opencode_text};

use std::collections::HashMap;
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use opencode_core::document::{
    sanitize_document_name, validate_document_payload, MAX_MESSAGE_ATTACHMENTS, MAX_MESSAGE_IMAGES,
    MAX_MESSAGE_IMAGE_BYTES, MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES, MAX_MESSAGE_TOTAL_IMAGE_BYTES,
    PDF_MEDIA_TYPE,
};
use opencode_core::image::{
    decode_base64, image_mime_for_bytes, sanitize_image_name, validate_tool_result_images,
    ALLOWED_IMAGE_TYPES,
};
use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::mode::AgentMode;
use opencode_core::now_millis;
use opencode_integrations::config::LoadedConfig;
use opencode_storage::repository::{
    NewSession, SessionDeleteReview, SessionRecord, SqliteRepository, StorageError,
};

/// Maximum accepted import payload (32 MiB), aligned with the T20 export cap.
pub const MAX_SESSION_IMPORT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of messages accepted in one import.
pub const MAX_IMPORT_MESSAGES: usize = 10_000;
/// Maximum number of parts accepted on one imported message.
pub const MAX_IMPORT_PARTS_PER_MESSAGE: usize = 2_000;
/// Maximum number of parts accepted across the whole import.
pub const MAX_IMPORT_TOTAL_PARTS: usize = 100_000;
/// Maximum characters kept in an imported session title.
pub const TITLE_MAX_CHARS: usize = 120;
/// Longest tool call id / tool name / step model id accepted verbatim.
const MAX_TOOL_IDENTIFIER_CHARS: usize = 200;
/// Longest exported model id considered (longer ids fall back to current).
const MAX_MODEL_ID_CHARS: usize = 200;

/// User attachment caps (mirroring the desktop composer validation, T34/T115).
const MAX_USER_ATTACHMENTS: usize = MAX_MESSAGE_ATTACHMENTS;
const MAX_USER_IMAGES: usize = MAX_MESSAGE_IMAGES;
const MAX_USER_IMAGE_BYTES: usize = MAX_MESSAGE_IMAGE_BYTES;
const MAX_USER_TOTAL_IMAGE_BYTES: usize = MAX_MESSAGE_TOTAL_IMAGE_BYTES;
const MAX_USER_TOTAL_ATTACHMENT_BYTES: usize = MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES;
/// Base64 length of the largest accepted user image, checked before decoding.
const MAX_ENCODED_USER_IMAGE_LEN: usize = MAX_USER_IMAGE_BYTES.div_ceil(3) * 4;

/// Typed export/import failures; every message is user-facing.
#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    /// Validation or user-facing failure with a clean message.
    #[error("{0}")]
    Invalid(String),
    /// SQLite persistence failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// The export payload could not be serialized.
    #[error("failed to serialize the session export: {0}")]
    Json(#[from] serde_json::Error),
    /// Reading the source file failed.
    #[error("failed to read `{path}`: {source}")]
    Read {
        /// Path shown in the message.
        path: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// Writing the export destination failed.
    #[error("failed to write `{path}`: {source}")]
    Write {
        /// Path shown in the message.
        path: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },
}

fn invalid(message: impl Into<String>) -> TransferError {
    TransferError::Invalid(message.into())
}

// ---------------------------------------------------------------------------
// Export payload (T20 wire format)
// ---------------------------------------------------------------------------

/// Session metadata in a T20 export (`SessionDto` shape; no workspace path
/// here — it lives at the top level as `workspace_path`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSession {
    /// Session UUID.
    pub id: Uuid,
    /// Parent session for subagent child sessions (always `None` for top-level
    /// sessions; exported verbatim when present).
    pub parent_id: Option<Uuid>,
    /// Session title (possibly empty).
    pub title: String,
    /// Session mode (`build` / `plan` / `explore`).
    pub mode: AgentMode,
    /// Model catalog id recorded on the session row.
    pub model_id: String,
    /// Creation time, Unix epoch milliseconds.
    pub created_at: i64,
    /// Last mutation time, Unix epoch milliseconds.
    pub updated_at: i64,
}

impl From<&SessionRecord> for ExportSession {
    fn from(record: &SessionRecord) -> Self {
        Self {
            id: record.id,
            parent_id: record.parent_id,
            title: record.title.clone(),
            mode: record.mode,
            model_id: record.model_id.clone(),
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }
}

/// One exported message (same fields as the desktop `MessageDto`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportMessage {
    /// Message UUID.
    pub id: Uuid,
    /// Owning session UUID.
    pub session_id: Uuid,
    /// Message author.
    pub role: Role,
    /// Ordered message parts (frozen [`MessagePart`] JSON).
    pub parts: Vec<MessagePart>,
    /// Creation time, Unix epoch milliseconds.
    pub created_at: i64,
}

impl From<&Message> for ExportMessage {
    fn from(message: &Message) -> Self {
        Self {
            id: message.id,
            session_id: message.session_id,
            role: message.role,
            parts: message.public_parts().cloned().collect(),
            created_at: message.created_at,
        }
    }
}

/// Deterministic T20 session export: session metadata, the session's workspace
/// path and every stored message, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionExport {
    /// Session metadata.
    pub session: ExportSession,
    /// Normalized (`/`) workspace path the session belonged to.
    pub workspace_path: String,
    /// Every stored message, oldest first, with its parts.
    pub messages: Vec<ExportMessage>,
}

/// Build the deterministic T20 export JSON for `session`.
///
/// The payload is pretty-printed with a trailing newline and contains no
/// wall-clock timestamp, so exporting an unchanged session twice yields
/// byte-identical text. `workspace_path` is the session's own stored workspace.
pub fn export_session_json(
    repository: &SqliteRepository,
    session: &SessionRecord,
) -> Result<String, TransferError> {
    let messages = repository.load_messages(session.id)?;
    let export = SessionExport {
        session: ExportSession::from(session),
        workspace_path: session.workspace_path.clone(),
        messages: messages.iter().map(ExportMessage::from).collect(),
    };
    let mut payload = serde_json::to_string_pretty(&export)?;
    payload.push('\n');
    Ok(payload)
}

/// Build a deterministic, content-free summary for troubleshooting.
/// Return its JSON and the exact message count from the same database read.
///
/// Use a separate allowlisted shape instead of editing the regular export.
/// In particular, no session or message identifiers, model names, timestamps,
/// filenames, signatures, tool identifiers, arguments or attachment bytes can
/// reach the writer. Omitting the `session` envelope prevents importing this
/// summary as though it were a restorable conversation.
pub fn export_sanitized_session_json(
    repository: &SqliteRepository,
    session: &SessionRecord,
) -> Result<(String, usize), TransferError> {
    #[derive(Serialize)]
    struct Summary {
        sanitized: bool,
        format: &'static str,
        mode: AgentMode,
        message_count: usize,
        messages: Vec<SummaryMessage>,
    }

    #[derive(Serialize)]
    struct SummaryMessage {
        role: Role,
        parts: Vec<SummaryPart>,
    }

    #[derive(Serialize)]
    struct SummaryPart {
        #[serde(rename = "type")]
        kind: &'static str,
    }

    let messages: Vec<_> = repository
        .load_messages(session.id)
        // Decoding errors can contain untrusted field values from the store.
        .map_err(|_| invalid("Could not read the session for a sanitized summary."))?
        .into_iter()
        .map(|message| SummaryMessage {
            role: message.role,
            parts: message
                .public_parts()
                .map(|part| SummaryPart { kind: part.kind() })
                .collect(),
        })
        .collect();
    let summary = Summary {
        sanitized: true,
        format: "sanitized_session_summary_v1",
        mode: session.mode,
        message_count: messages.len(),
        messages,
    };
    let mut payload = serde_json::to_string_pretty(&summary)?;
    payload.push('\n');
    Ok((payload, summary.message_count))
}

/// Atomically write an export payload to `destination` (sibling temp file +
/// `sync_all` + rename). The parent directory must already exist. A directory
/// destination is rejected with a clean error.
pub fn write_export_atomic(destination: &Path, payload: &str) -> Result<(), TransferError> {
    let display = destination.display().to_string();
    if destination.as_os_str().is_empty() {
        return Err(invalid("the export path is empty"));
    }
    match std::fs::metadata(destination) {
        Ok(metadata) if metadata.is_dir() => {
            return Err(invalid(format!(
                "`{display}` is a directory; choose a file path for the export"
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(TransferError::Write {
                path: display,
                source,
            })
        }
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty());
    let parent = match parent {
        Some(parent) => parent,
        None => Path::new("."),
    };
    if !parent.is_dir() {
        return Err(invalid(format!(
            "the parent directory of `{display}` does not exist"
        )));
    }
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("session");
    let temp = parent.join(format!(".{file_name}.tmp-{}", Uuid::new_v4()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
        drop(file);
        #[cfg(windows)]
        {
            // std::fs::rename does not replace an existing destination on
            // Windows; remove the old file only after the temp file is safely
            // on disk.
            if destination.exists() {
                let _ = std::fs::remove_file(destination);
            }
        }
        std::fs::rename(&temp, destination)
    })();
    if let Err(source) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(TransferError::Write {
            path: display,
            source,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Import parsing (T58 wire format)
// ---------------------------------------------------------------------------

/// One validated, ready-to-write imported message (fresh id, remapped parts).
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedMessage {
    /// Fresh UUID assigned to the imported message.
    pub id: Uuid,
    /// Message author.
    pub role: Role,
    /// Validated parts with compaction pointers remapped.
    pub parts: Vec<MessagePart>,
    /// Preserved export timestamp (or now when the export omitted it).
    pub created_at: i64,
}

/// Result of validating an exported session JSON payload.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSessionImport {
    /// Sanitized, bounded session title.
    pub title: String,
    /// Valid exported mode, or `None` to fall back to the current mode.
    pub mode: Option<AgentMode>,
    /// Requested model id (possibly empty / unknown); resolved against the
    /// current catalog and provider keys by [`import_into_workspace`].
    pub model_id: String,
    /// Messages in export order with fresh ids and remapped parts.
    pub messages: Vec<ImportedMessage>,
}

/// Tolerant wire shape of an export envelope: unknown fields are ignored, ids
/// and timestamps are optional (validated when present) and only `messages` +
/// the `session` object are structurally required.
#[derive(Debug, Deserialize)]
struct ImportEnvelope {
    session: ImportSession,
    /// Source workspace path: validated as a string when present, ignored.
    #[serde(default, rename = "workspace_path")]
    _workspace_path: Option<String>,
    messages: Vec<ImportMessage>,
}

#[derive(Debug, Deserialize)]
struct ImportSession {
    /// Source session id: validated as a UUID when present, ignored (fresh id).
    #[serde(default, rename = "id")]
    _id: Option<Uuid>,
    /// Source parent id: validated as a UUID when present, ignored (imported
    /// sessions are always top-level).
    #[serde(default, rename = "parent_id")]
    _parent_id: Option<Uuid>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    created_at: Option<i64>,
    #[serde(default)]
    updated_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct ImportMessage {
    /// Source message id: validated as a UUID when present, used only for the
    /// old → new compaction-pointer map.
    #[serde(default, rename = "id")]
    id: Option<Uuid>,
    /// Source session id: validated as a UUID when present, ignored.
    #[serde(default, rename = "session_id")]
    _session_id: Option<Uuid>,
    role: Role,
    #[serde(default)]
    parts: Vec<MessagePart>,
    #[serde(default)]
    created_at: Option<i64>,
}

fn too_large() -> TransferError {
    invalid(format!(
        "the session file is too large to import ({} MiB limit)",
        MAX_SESSION_IMPORT_BYTES / (1024 * 1024)
    ))
}

/// Read and validate a session export file from `path` (relative or absolute,
/// `.json`, regular file, bounded). Read-only: the source is never modified.
pub fn read_import_file(path: &Path) -> Result<String, TransferError> {
    let display = path.display().to_string();
    if path.as_os_str().is_empty() {
        return Err(invalid("choose a session JSON file to import"));
    }
    match path.extension() {
        Some(extension) if extension.eq_ignore_ascii_case("json") => {}
        _ => {
            return Err(invalid(format!(
                "`{display}` is not a .json session export file"
            )))
        }
    }
    crate::local_context::validate_user_path(path)
        .map_err(|_| invalid("choose a local session JSON file"))?;
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(invalid(format!(
                "the session file `{display}` was not found"
            )))
        }
        Err(source) => {
            return Err(TransferError::Read {
                path: display,
                source,
            })
        }
    };
    if metadata.is_dir() {
        return Err(invalid(format!(
            "`{display}` is a directory; choose a .json session export file"
        )));
    }
    if !metadata.is_file() {
        return Err(invalid(format!(
            "`{display}` is not a regular session export file"
        )));
    }
    let length = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
    if length > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    let bytes = read_import_bytes(path)
        .ok_or_else(|| invalid("could not read a stable, unlinked session file"))?;
    if bytes.len() > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    String::from_utf8(bytes).map_err(|_| invalid("the session file is not valid UTF-8"))
}

/// Read a user-selected JSON file through the same bounded, no-follow
/// handle checks on both hosts. The extra byte lets the caller distinguish
/// growth past the limit from a valid file of exactly the maximum size.
pub fn read_import_bytes(path: &Path) -> Option<Vec<u8>> {
    crate::local_context::validate_user_path(path).ok()?;
    if !path.extension()?.eq_ignore_ascii_case("json") {
        return None;
    }
    let dir = path.parent()?;
    let parent = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    }
    .canonicalize()
    .ok()?;
    crate::local_context::validate_user_path(&parent).ok()?;
    opencode_storage::guarded_file::read_regular_prefix(
        &parent,
        Path::new(path.file_name()?),
        MAX_SESSION_IMPORT_BYTES + 1,
    )
}

/// Validate and normalize an exported session JSON payload.
///
/// Pure and side-effect free: no session, message or file is created here.
/// Every rejection returns a clean user-facing message.
pub fn parse_session_import(json: &str) -> Result<ParsedSessionImport, TransferError> {
    if json.trim().is_empty() {
        return Err(invalid("the session file is empty"));
    }
    if json.len() > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    let envelope: ImportEnvelope = serde_json::from_str(json).map_err(|error| {
        use serde_json::error::Category;
        match error.classify() {
            Category::Syntax | Category::Eof => invalid("the session file is not valid JSON"),
            _ => invalid(format!(
                "this file is not a valid TruongCode session export: {error}"
            )),
        }
    })?;

    if envelope.messages.len() > MAX_IMPORT_MESSAGES {
        return Err(invalid(format!(
            "the session export has too many messages ({}, limit {MAX_IMPORT_MESSAGES})",
            envelope.messages.len()
        )));
    }
    let total_parts: usize = envelope
        .messages
        .iter()
        .map(|message| message.parts.len())
        .sum();
    if total_parts > MAX_IMPORT_TOTAL_PARTS {
        return Err(invalid(format!(
            "the session export has too many message parts ({total_parts}, limit {MAX_IMPORT_TOTAL_PARTS})"
        )));
    }
    for (index, message) in envelope.messages.iter().enumerate() {
        if message.parts.len() > MAX_IMPORT_PARTS_PER_MESSAGE {
            return Err(invalid(format!(
                "message {} has too many parts ({}, limit {MAX_IMPORT_PARTS_PER_MESSAGE})",
                index + 1,
                message.parts.len()
            )));
        }
    }

    if envelope.session.created_at.is_some_and(|value| value < 0)
        || envelope.session.updated_at.is_some_and(|value| value < 0)
    {
        return Err(invalid(
            "the session export has an invalid session timestamp",
        ));
    }
    let title = sanitize_import_title(envelope.session.title.as_deref().unwrap_or_default());
    let mode = envelope
        .session
        .mode
        .as_deref()
        .map(str::trim)
        .and_then(|raw| raw.parse::<AgentMode>().ok());
    let model_id = sanitize_model_id(envelope.session.model_id.as_deref());

    // Fresh message ids + old → new map for compaction pointers.
    let mut id_map: HashMap<Uuid, Uuid> = HashMap::new();
    let mut new_ids: Vec<Uuid> = Vec::with_capacity(envelope.messages.len());
    for message in &envelope.messages {
        let new_id = Uuid::new_v4();
        if let Some(old_id) = message.id {
            if id_map.insert(old_id, new_id).is_some() {
                return Err(invalid(
                    "the session export contains duplicate message ids and cannot be imported",
                ));
            }
        }
        new_ids.push(new_id);
    }

    let mut messages: Vec<ImportedMessage> = Vec::with_capacity(envelope.messages.len());
    for (index, message) in envelope.messages.into_iter().enumerate() {
        let position = index + 1;
        let created_at = match message.created_at {
            Some(value) if value < 0 => {
                return Err(invalid(format!(
                    "message {position} has an invalid timestamp"
                )))
            }
            Some(value) => value,
            None => now_millis(),
        };
        let mut parts = message.parts;
        validate_parts(position, message.role, &mut parts, &id_map)?;
        messages.push(ImportedMessage {
            id: new_ids[index],
            role: message.role,
            parts,
            created_at,
        });
    }

    Ok(ParsedSessionImport {
        title,
        mode,
        model_id,
        messages,
    })
}

/// Sanitize the exported title: control characters become spaces, whitespace is
/// collapsed, the result is trimmed and capped at [`TITLE_MAX_CHARS`]. An
/// empty/control-only title becomes `"Imported session"`.
fn sanitize_import_title(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let capped: String = collapsed.chars().take(TITLE_MAX_CHARS).collect();
    let trimmed = capped.trim();
    if trimmed.is_empty() {
        "Imported session".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Keep a usable exported model id; blank, control-bearing and over-long ids
/// fall back to the current model.
fn sanitize_model_id(raw: Option<&str>) -> String {
    let Some(value) = raw else {
        return String::new();
    };
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_MODEL_ID_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return String::new();
    }
    trimmed.to_owned()
}

/// Validate and normalize attachments in place. An import can contain up
/// to 20 MiB of media per message, so avoid copying encoded payloads.
pub(super) fn validate_parts(
    position: usize,
    role: Role,
    parts: &mut [MessagePart],
    id_map: &HashMap<Uuid, Uuid>,
) -> Result<(), TransferError> {
    let count = parts
        .iter()
        .filter(|part| {
            matches!(
                part,
                MessagePart::Image { .. } | MessagePart::Document { .. }
            )
        })
        .count();
    if count > MAX_USER_ATTACHMENTS {
        return Err(invalid(format!(
            "message {position} has too many attachments ({count}, limit {MAX_USER_ATTACHMENTS})"
        )));
    }
    let mut image_count: usize = 0;
    let mut image_bytes: usize = 0;
    let mut total_bytes: usize = 0;
    for part in parts {
        match part {
            MessagePart::Image {
                media_type,
                data,
                name,
            } => {
                image_count += 1;
                if image_count > MAX_USER_IMAGES {
                    return Err(invalid(format!(
                        "message {position} has too many images ({image_count}, limit {MAX_USER_IMAGES})"
                    )));
                }
                *media_type = media_type.trim().to_ascii_lowercase();
                if !ALLOWED_IMAGE_TYPES.contains(&media_type.as_str()) {
                    return Err(invalid(format!(
                        "message {position} has an invalid image attachment: only PNG, JPEG, WebP or GIF images are supported"
                    )));
                }
                if data.trim().is_empty() {
                    return Err(invalid(format!(
                        "message {position} has an invalid image attachment: image data is empty"
                    )));
                }
                if data.len() > MAX_ENCODED_USER_IMAGE_LEN {
                    return Err(invalid(format!(
                        "message {position} has an invalid image attachment: image is too large (max 8 MB)"
                    )));
                }
                let decoded = decode_base64(data).map_err(|error| {
                    invalid(format!(
                        "message {position} has an invalid image attachment: {error}"
                    ))
                })?;
                if decoded.is_empty() {
                    return Err(invalid(format!(
                        "message {position} has an invalid image attachment: image data is empty"
                    )));
                }
                if decoded.len() > MAX_USER_IMAGE_BYTES {
                    return Err(invalid(format!(
                        "message {position} has an invalid image attachment: image is too large (max 8 MB)"
                    )));
                }
                image_bytes = image_bytes.saturating_add(decoded.len());
                if image_bytes > MAX_USER_TOTAL_IMAGE_BYTES {
                    return Err(invalid(format!(
                        "message {position} has invalid image attachments: images are too large together (max 16 MB)"
                    )));
                }
                if image_mime_for_bytes(&decoded) != Some(media_type.as_str()) {
                    return Err(invalid(format!(
                        "message {position} has an invalid image attachment: image data does not match its declared type"
                    )));
                }
                total_bytes += decoded.len();
                *name = sanitize_image_name(name.as_deref());
            }
            MessagePart::Document {
                media_type,
                data,
                name,
            } => {
                if role != Role::User {
                    return Err(invalid(format!("message {position} has an invalid PDF attachment: only user messages can contain documents")));
                }
                total_bytes += validate_document_payload(media_type, data).map_err(|error| {
                    invalid(format!(
                        "message {position} has an invalid PDF attachment: {error}"
                    ))
                })?;
                *media_type = PDF_MEDIA_TYPE.to_owned();
                *name = Some(sanitize_document_name(name.as_deref()));
            }
            MessagePart::ToolCall { call_id, name, .. } => {
                validate_identifier(position, "tool call id", call_id)?;
                validate_identifier(position, "tool name", name)?;
            }
            MessagePart::ToolResult {
                call_id,
                name,
                images,
                ..
            } => {
                validate_identifier(position, "tool call id", call_id)?;
                validate_identifier(position, "tool name", name)?;
                if !images.is_empty() {
                    validate_tool_result_images(images).map_err(|error| {
                        invalid(format!(
                            "message {position} has an invalid tool-result image: {error}"
                        ))
                    })?;
                    for image in images.iter_mut() {
                        image.media_type = image.media_type.trim().to_ascii_lowercase();
                        image.name = sanitize_image_name(image.name.as_deref());
                    }
                }
            }
            MessagePart::StepMeta {
                model_id, cost_usd, ..
            } => {
                validate_identifier(position, "step model id", model_id)?;
                if !cost_usd.is_finite() || *cost_usd < 0.0 {
                    return Err(invalid(format!(
                        "message {position} has an invalid step cost in its metadata"
                    )));
                }
            }
            MessagePart::Compaction {
                compacted_up_to_message_id,
                ..
            } => {
                if let Some(mapped) = id_map.get(compacted_up_to_message_id) {
                    *compacted_up_to_message_id = *mapped;
                }
            }
            MessagePart::ProviderReplay(_) => {
                return Err(invalid(
                    "Session imports cannot contain private provider data.",
                ))
            }
            MessagePart::Text { .. } | MessagePart::Reasoning { .. } => {}
        }

        if total_bytes > MAX_USER_TOTAL_ATTACHMENT_BYTES {
            return Err(invalid(format!(
                "message {position} has invalid attachments: files are too large together (max 20 MB)"
            )));
        }
    }
    Ok(())
}

/// Tool ids / names / step model ids must be non-empty and bounded.
fn validate_identifier(position: usize, label: &str, value: &str) -> Result<(), TransferError> {
    if value.trim().is_empty() {
        return Err(invalid(format!(
            "message {position} has an empty {label} and cannot be imported"
        )));
    }
    if value.chars().count() > MAX_TOOL_IDENTIFIER_CHARS {
        return Err(invalid(format!(
            "message {position} has a {label} longer than {MAX_TOOL_IDENTIFIER_CHARS} characters"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(invalid(format!(
            "message {position} has a {label} containing control characters"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Import into the workspace
// ---------------------------------------------------------------------------

/// Result of a successful CLI import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportResult {
    /// Newly created session row (fresh id, current workspace, effective mode
    /// and model).
    pub session: SessionRecord,
    /// Number of imported messages.
    pub message_count: usize,
    /// Number of imported parts across all messages.
    pub part_count: usize,
}

/// Preserve visible thinking for history and re-export, without treating it
/// as replayable provider state. An imported transcript cannot authenticate
/// its original route, account, or even its signatures. The inert marker
/// makes the native adapters skip legacy unscoped reasoning replay and is
/// stripped from all public views. It carries no provider payload.
pub fn imported_parts_for_storage(parts: &[MessagePart]) -> Vec<MessagePart> {
    marked_import(parts.to_vec())
}

fn marked_import(mut stored: Vec<MessagePart>) -> Vec<MessagePart> {
    if stored
        .iter()
        .any(|part| matches!(part, MessagePart::Reasoning { .. }))
    {
        stored.push(MessagePart::ProviderReplay(opencode_core::ProviderReplay {
            provider: "imported_history".into(),
            data: serde_json::Value::Null,
        }));
    }
    stored
}

impl ParsedSessionImport {
    /// Commit the already validated messages in their original order. The
    /// caller selects the effective project, mode and model. Move large
    /// attachment buffers directly into storage without cloning them.
    pub fn persist(
        self,
        repository: &SqliteRepository,
        new: &NewSession,
    ) -> Result<SessionDeleteReview, StorageError> {
        repository.import_session_history(new, |session_id| {
            self.messages
                .into_iter()
                .map(|entry| Message {
                    id: entry.id,
                    session_id,
                    role: entry.role,
                    parts: marked_import(entry.parts),
                    created_at: entry.created_at,
                })
                .collect()
        })
    }
}

/// Import a validated payload as a new session in the current workspace.
///
/// The effective model mirrors the desktop T58 rule: the exported `model_id`
/// is used only when it resolves in the current catalog and its provider has a
/// usable key; otherwise the configured current model (build-mode model, else
/// the first catalog model) is used. The effective mode is the exported valid
/// mode, else `build`.
///
/// Commit the new session and its messages atomically. A failure while
/// writing any part rolls back the entire conversation.
pub fn import_into_workspace(
    repository: &SqliteRepository,
    workspace_key: &str,
    loaded: &LoadedConfig,
    parsed: ParsedSessionImport,
) -> Result<ImportResult, TransferError> {
    let mode = parsed.mode.unwrap_or(AgentMode::Build);
    let current_model = current_model_id(loaded).ok_or_else(|| {
        invalid(
            "no model is configured for this workspace: set `default_model` in opencode.toml or configure a model catalog",
        )
    })?;
    let model_id = import_effective_model(loaded, &parsed.model_id, &current_model);

    let new_session = NewSession::new(workspace_key, model_id)
        .with_mode(mode)
        .with_title(parsed.title.clone());
    let message_count = parsed.messages.len();
    let part_count = parsed.messages.iter().map(|entry| entry.parts.len()).sum();
    let receipt = parsed.persist(repository, &new_session)?;
    Ok(ImportResult {
        session: receipt.root().clone(),
        message_count,
        part_count,
    })
}

/// The configured current build-mode model id, falling back to the first
/// catalog model. `None` only when the catalog and config are both empty.
fn current_model_id(loaded: &LoadedConfig) -> Option<String> {
    if let Some(id) = loaded.config.model_id_for_mode(AgentMode::Build) {
        if loaded.catalog.model(id).is_some() {
            return Some(id.to_owned());
        }
    }
    loaded.catalog.models.first().map(|model| model.id.clone())
}

/// T58 model rule: exported model only when it resolves in the current catalog
/// and its provider has a usable key (env or `auth.toml`); otherwise current.
fn import_effective_model(loaded: &LoadedConfig, requested: &str, current: &str) -> String {
    let requested = requested.trim();
    if requested.is_empty() || requested == current {
        return current.to_owned();
    }
    match loaded.catalog.model(requested) {
        Some(spec) if loaded.resolve_api_key_for_provider(&spec.provider).is_ok() => {
            requested.to_owned()
        }
        _ => current.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::document::MAX_DOCUMENT_BYTES;
    use opencode_core::image::encode_base64;

    #[test]
    fn provider_replay_survives_sqlite_but_never_portable_history() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let session = repo
            .create_session(&NewSession::new("/project", "test"))
            .unwrap();
        let private = MessagePart::ProviderReplay(opencode_core::ProviderReplay {
            provider: "adapter".into(),
            data: serde_json::json!({"encrypted":"local only"}),
        });
        let message = Message::new(
            session.id,
            Role::Assistant,
            vec![MessagePart::text("answer"), private.clone()],
            123,
        );
        repo.append_message(&message).unwrap();
        assert_eq!(repo.load_messages(session.id).unwrap(), vec![message]);
        let export = export_session_json(&repo, &session).unwrap();
        let (sanitized, count) = export_sanitized_session_json(&repo, &session).unwrap();
        assert_eq!(count, 1);
        for payload in [&export, &sanitized] {
            assert!(!payload.contains("provider_replay"));
            assert!(!payload.contains("local only"));
        }
        let mut value: serde_json::Value = serde_json::from_str(&export).unwrap();
        assert_eq!(
            value["messages"][0]["parts"],
            serde_json::json!([{"type":"text","text":"answer"}])
        );
        value["messages"][0]["parts"][0] = serde_json::to_value(private).unwrap();
        let err = parse_session_import(&value.to_string()).unwrap_err();
        assert!(err.to_string().contains("private provider data"));
    }

    #[test]
    fn pdf_import_combined_limit_counts_decoded_bytes_across_part_types() {
        fn payload(header: &[u8], size: usize) -> String {
            let mut bytes = header.to_vec();
            bytes.resize(size, 0);
            encode_base64(&bytes)
        }

        let image =
            |size| MessagePart::image("image/png", payload(b"\x89PNG\r\n\x1a\n", size), None);
        let remaining = MAX_USER_TOTAL_ATTACHMENT_BYTES - MAX_DOCUMENT_BYTES;
        let mut parts = [
            MessagePart::document(
                PDF_MEDIA_TYPE,
                payload(b"%PDF-1.4\n", MAX_DOCUMENT_BYTES),
                None,
            ),
            image(remaining),
        ];
        validate_parts(1, Role::User, &mut parts, &HashMap::new()).expect("exactly 20 MiB");
        parts[1] = image(remaining + 1);
        let error = validate_parts(1, Role::User, &mut parts, &HashMap::new())
            .expect_err("one byte over cap");
        assert!(
            error.to_string().contains("files are too large together"),
            "{error}"
        );
    }
}
