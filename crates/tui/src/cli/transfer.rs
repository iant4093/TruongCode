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
//! Import always creates a fresh chat unless the caller explicitly requests
//! an ownerless skip for matching local content. New chats follow the same
//! transfer rules as the desktop client.
//!
//! * the imported session always gets a fresh UUID and belongs to the
//!   destination workspace (the source `workspace_path` is ignored);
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
//!   (env or `auth.toml`). A missing route falls back to the current model.
//!   Duplicate IDs on either selected route stop the import.
//! * everything is validated **before** any row is created, and a failure while
//!   writing messages deletes the partial session (cascade), so invalid input
//!   never leaves a half-imported thread behind;
//! * attachments follow the recording, image and PDF import rules. Only
//!   PNG, JPEG, WebP or GIF images (strict base64, magic bytes must match the
//!   declared MIME, ≤ 4 images per message, ≤ 8 MiB each and ≤ 16 MiB total)
//!   and `application/pdf` documents (strict base64, `%PDF-` magic in the
//!   leading 1024 bytes, ≤ 16 MiB each) and supported audio/video containers
//!   (strict base64, ≤ 4 recordings of ≤ 16 MiB each) are accepted.
//!   User messages share a limit of ≤ 8 attachments total and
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
mod portable;
pub use opencode::{parse_opencode_media, parse_opencode_text};
pub(super) use portable::opencode_transfer;
pub use portable::reviewed_opencode_transfer;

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
use opencode_integrations::config::{ConfigError, LoadedConfig, ResolvedModel};
use opencode_storage::repository::{
    CheckedImport, NewSession, SessionDeleteReview, SessionRecord, SqliteRepository, StorageError,
};

/// Local session dates must be nonnegative and representable by the
/// WebView and OpenCode (ECMAScript TimeClip, in epoch milliseconds).
pub fn valid_import_timestamp(millis: i64) -> bool {
    (0..=8_640_000_000_000_000).contains(&millis)
}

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

/// Build deterministic T20 export JSON for a chat without recordings.
/// Full recording exports require an explicit, private destination.
///
/// The payload is pretty-printed with a trailing newline and contains no
/// wall-clock timestamp, so exporting an unchanged session twice yields
/// byte-identical text. `workspace_path` is the session's own stored workspace.
pub fn export_session_json(
    repository: &SqliteRepository,
    session: &SessionRecord,
) -> Result<String, TransferError> {
    Ok(ordinary_session_json(repository, session)?.0)
}

pub(super) fn ordinary_session_json(
    repository: &SqliteRepository,
    session: &SessionRecord,
) -> Result<(String, usize), TransferError> {
    let export = export_history(repository, session, false)?;
    let mut payload = serde_json::to_string_pretty(&export)?;
    payload.push('\n');
    Ok((payload, export.messages.len()))
}

const RECORDING_CHOICE:&str="This session contains recordings. Use --sanitize for a summary or select the session ID or --pick with --include-recordings -o NEW.json for the full chat.";
const RECORDING_LIMIT: &str =
    "The full chat including recordings exceeds the session import limits (32 MiB).";
const EXPORT_CHANGED: &str = "The chat changed. Select the session and export again.";
const RECORDING_PATH: &str = "Select a new local .json file in an existing folder without links.";
const RECORDING_IO: &str = "Could not save the private recording export.";
const RECORDING_INVALID: &str = "Cannot export the recording. The stored attachment is invalid.";

// Check the selected row and its disclosure class in one read snapshot.
// A missing attachment or mode mismatch must never retry in the other mode.
fn export_history(
    repository: &SqliteRepository,
    session: &SessionRecord,
    recordings: bool,
) -> Result<SessionExport, TransferError> {
    use opencode_storage::repository::SessionExportHistory;
    let limit = recordings.then_some(MAX_SESSION_IMPORT_BYTES);
    let rows = match repository
        .session_export_history(session, limit)
        .map_err(|_| invalid("Could not read the selected chat for export."))?
    {
        Some(SessionExportHistory::Messages(rows)) => rows,
        Some(SessionExportHistory::NeedsRecordingSave) => return Err(invalid(RECORDING_CHOICE)),
        Some(SessionExportHistory::NoRecordings) => {
            return Err(invalid(
                "This chat has no recordings. Omit --include-recordings.",
            ))
        }
        Some(SessionExportHistory::TooLarge) => return Err(invalid(RECORDING_LIMIT)),
        None => return Err(invalid(EXPORT_CHANGED)),
    };
    let mut export = SessionExport {
        session: ExportSession::from(session),
        workspace_path: session.workspace_path.clone(),
        messages: rows.iter().map(ExportMessage::from).collect(),
    };
    drop(rows);
    let mut found = false;
    for (index, message) in export.messages.iter_mut().enumerate() {
        if !message
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Recording { .. }))
        {
            continue;
        }
        if !recordings {
            return Err(invalid(RECORDING_CHOICE));
        }
        found = true;
        validate_parts(index + 1, message.role, &mut message.parts, &HashMap::new())
            .map_err(|_| invalid(RECORDING_INVALID))?;
    }
    if found != recordings {
        return Err(invalid(EXPORT_CHANGED));
    }
    Ok(export)
}

// SQLite caps the compact part JSON before reading it. Bound the actual
// pretty-printed output too, before creating any file or publishing a byte.
#[derive(Default)]
struct RecordingBuffer(zeroize::Zeroizing<Vec<u8>>);
impl std::io::Write for RecordingBuffer {
    fn write(&mut self, chunk: &[u8]) -> std::io::Result<usize> {
        if chunk.len() > MAX_SESSION_IMPORT_BYTES - self.0.len() {
            return Err(std::io::Error::other(RECORDING_LIMIT));
        }
        self.0.extend_from_slice(chunk);
        Ok(chunk.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Session exports and final answers can contain private text.
// Keep the chosen directory open across the read or provider turn.
pub(super) struct OutputTarget {
    path_error: &'static str,
    io_error: &'static str,
    path: std::path::PathBuf,
    directory: crate::worktrees::WorkspaceDirectory,
}

impl OutputTarget {
    pub(super) fn select_export(destination: &Path) -> Result<Self, TransferError> {
        let target = Self::resolve(
            destination,
            "Choose a new export file in an existing local parent directory without links.",
            "Could not save the session export. Check that the destination is still available.",
        )?;
        // Do not open or read an existing destination, including a link.
        if let Ok(metadata) = target.path.symlink_metadata() {
            return Err(invalid(
                if metadata.is_dir() && !crate::local_context::is_link(&metadata) {
                    "The export destination is a directory. Choose a new file."
                } else {
                    "The export destination already exists. Choose a new file."
                },
            ));
        }
        target.check()?;
        Ok(target)
    }

    pub(super) fn select_recording(destination: &Path) -> Result<Self, TransferError> {
        if !destination
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            return Err(invalid(RECORDING_PATH));
        }
        Self::select(destination, RECORDING_PATH, RECORDING_IO)
    }

    pub(super) fn select_answer(destination: &Path) -> Result<Self, TransferError> {
        Self::select(
            destination,
            "--output-last-message needs a new file in an existing local directory without links.",
            "Could not save the final answer to --output-last-message.",
        )
    }

    /// A new answer file must never occupy an application directory,
    /// database, journal, log or configuration file.
    pub(super) fn outside_profile(
        &self,
        paths: &opencode_integrations::config::ConfigPaths,
        ephemeral: bool,
    ) -> Result<(), TransferError> {
        let message = if ephemeral {
            "Use --output-last-message outside the app data, settings and state folders for a temporary run."
        } else {
            "Use --output-last-message outside the app data, settings and state folders."
        };
        self.check_profile(paths, message)
    }

    pub(super) fn outside_export_profile(
        &self,
        paths: &opencode_integrations::config::ConfigPaths,
    ) -> Result<(), TransferError> {
        self.check_profile(
            paths,
            "Choose an export file outside the app data, settings and state folders.",
        )
    }

    fn check_profile(
        &self,
        paths: &opencode_integrations::config::ConfigPaths,
        message: &'static str,
    ) -> Result<(), TransferError> {
        let bad = || invalid(message);
        let state =
            opencode_storage::snapshots::default_state_root().map(|root| root.join("opencode-rs"));
        for root in [
            Some(&paths.data_dir),
            Some(&paths.global_config_dir),
            state.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let path = crate::worktrees::checked_user_directory(root).map_err(|_| bad())?;
            let protected = match std::fs::canonicalize(&path) {
                Ok(real) => crate::runtime::strip_verbatim_prefix(real),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let first = Self::first_missing_component(&path).ok_or_else(bad)?;
                    // Reserve ASCII case variants on these platforms even on
                    // case-sensitive volumes. Never create probe files.
                    if self.path == first
                        || (cfg!(any(windows, target_os = "macos"))
                            && self.path.parent() == first.parent()
                            && self
                                .path
                                .as_os_str()
                                .eq_ignore_ascii_case(first.as_os_str()))
                    {
                        return Err(bad());
                    }
                    path
                }
                Err(_) => return Err(bad()),
            };
            if self.path.starts_with(&protected) || protected.starts_with(&self.path) {
                return Err(bad());
            }
        }
        Ok(())
    }

    // The destination's parent already exists. A file can block a missing
    // root only by occupying the first absent component. Resolve the existing
    // parent to the same physical spelling used by the selected directory.
    fn first_missing_component(mut path: &Path) -> Option<std::path::PathBuf> {
        while let Some(parent) = path.parent() {
            match parent.canonicalize() {
                Ok(real) => {
                    return Some(
                        crate::runtime::strip_verbatim_prefix(real).join(path.file_name()?),
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => path = parent,
                Err(_) => return None,
            }
        }
        None
    }

    fn select(
        destination: &Path,
        path_error: &'static str,
        io_error: &'static str,
    ) -> Result<Self, TransferError> {
        let target = Self::resolve(destination, path_error, io_error)?;
        target.check()?;
        Ok(target)
    }

    fn resolve(
        destination: &Path,
        path_error: &'static str,
        io_error: &'static str,
    ) -> Result<Self, TransferError> {
        let bad = || invalid(path_error);
        crate::local_context::validate_user_path(destination).map_err(|_| bad())?;
        let raw = destination.to_str().ok_or_else(bad)?;
        let name = destination
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(bad)?;
        if !raw.ends_with(name) || raw.chars().any(char::is_control) || name.contains([':', '\\']) {
            return Err(bad());
        }
        let absolute = std::path::absolute(destination).map_err(|_| bad())?;
        let parent = crate::worktrees::checked_user_directory(absolute.parent().ok_or_else(bad)?)
            .map_err(|_| bad())?;
        let directory = crate::worktrees::WorkspaceDirectory::open(&parent).map_err(|_| bad())?;
        Ok(Self {
            path_error,
            io_error,
            path: parent.join(name),
            directory,
        })
    }

    fn check(&self) -> Result<(), TransferError> {
        if self.directory.is_current()
            && matches!(self.path.symlink_metadata(),Err(error) if error.kind()==std::io::ErrorKind::NotFound)
        {
            return Ok(());
        }
        Err(invalid(self.path_error))
    }

    pub(super) fn save(
        &self,
        repository: opencode_storage::repository::ExportReader,
        session: &SessionRecord,
    ) -> Result<(usize, usize), TransferError> {
        self.check()?;
        let export = repository.materialize(|db| export_history(db, session, true))?;
        let mut body = RecordingBuffer::default();
        serde_json::to_writer_pretty(&mut body, &export).map_err(|_| invalid(RECORDING_LIMIT))?;
        body.write_all(b"\n")
            .map_err(|_| invalid(RECORDING_LIMIT))?;
        let count = export.messages.len();
        drop(export);
        self.write_new(&body.0)?;
        Ok((count, body.0.len()))
    }

    pub(super) fn write_new(&self, body: &[u8]) -> Result<(), TransferError> {
        self.check()?;
        let parent = self.path.parent().ok_or_else(|| invalid(self.path_error))?;
        // NamedTempFile creates a private file (0600 on Unix). Never
        // replace an existing file, even after the final identity check.
        let mut file =
            tempfile::NamedTempFile::new_in(parent).map_err(|_| invalid(self.io_error))?;
        self.check()?;
        file.write_all(body)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|_| invalid(self.io_error))?;
        self.check()?;
        file.persist_noclobber(&self.path)
            .map_err(|_| invalid(self.io_error))?;
        Ok(())
    }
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

    // The sanitized path never asks the store for any message payload.
    const UNAVAILABLE: &str = "Could not read the session for a sanitized summary.";
    let messages: Vec<_> = repository
        .session_export_shape(session)
        .map_err(|_| invalid(UNAVAILABLE))?
        .ok_or_else(|| invalid(UNAVAILABLE))?
        .into_iter()
        .map(|message| SummaryMessage {
            role: message.role,
            parts: message
                .kinds
                .into_iter()
                .map(|kind| SummaryPart { kind })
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

/// Write an export to a new private file in an existing local directory.
/// Callers spanning a picker hold the same checked target across the choice.
pub fn write_export_atomic(destination: &Path, payload: &str) -> Result<(), TransferError> {
    OutputTarget::select_export(destination)?.write_new(payload.as_bytes())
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

// Native and OpenCode containers have different rules for media, tools
// and source metadata. Never let a mixed file pick one by field order.
const MIXED_EXPORT: &str = "ambiguous session export with both session and info";

fn mixed_envelope<'de, D: serde::Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(serde::de::Error::custom(MIXED_EXPORT))
}

// Only omission defaults to None. Explicit null is still a supplied field
// for IgnoredAny, and is an invalid parts array for Vec<MessagePart>.
fn supplied<'de, D, T>(value: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(value).map(Some)
}

/// Tolerant wire shape of an export envelope: unknown fields are ignored, ids
/// and timestamps are optional (validated when present) and only `messages` +
/// the `session` object are structurally required.
#[derive(Debug, Deserialize)]
struct ImportEnvelope {
    session: ImportSession,
    #[serde(default, deserialize_with = "supplied")]
    info: Option<serde::de::IgnoredAny>,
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
    #[serde(default, deserialize_with = "supplied")]
    parts: Option<Vec<MessagePart>>,
    #[serde(default, deserialize_with = "supplied")]
    text: Option<serde::de::IgnoredAny>,
    #[serde(default, deserialize_with = "supplied")]
    content: Option<serde::de::IgnoredAny>,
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

// Keep parser metadata private to the import command. A missing time is
// replaced by the current clock only for storage, never for comparison.
pub(super) struct ImportInput {
    parsed: ParsedSessionImport,
    supplied_times: Vec<bool>,
    redacted_only: bool,
}

/// The explicit format never falls back to a native or older envelope.
pub(super) fn parse_current_opencode(json: &str) -> Result<ImportInput, TransferError> {
    opencode::parse(json, opencode::Projection::Current)
}

pub(super) fn parse_input(
    json: &str,
    from_opencode: bool,
    include_media: bool,
) -> Result<(ImportInput, bool), TransferError> {
    if from_opencode {
        let mode = if include_media {
            opencode::Projection::Media
        } else {
            opencode::Projection::Text
        };
        return opencode::parse(json, mode).map(|input| (input, true));
    }
    // Auto-detection is deliberately text-only. Media needs two explicit
    // options even if a future caller bypasses the CLI argument checks.
    if include_media {
        return Err(invalid("embedded OpenCode media requires --from-opencode"));
    }
    if opencode::current_export(json) {
        return opencode::parse(json, opencode::Projection::Text).map(|input| (input, true));
    }
    parse_native(json).map(|input| (input, false))
}

/// Validate and normalize an exported session JSON payload.
///
/// Pure and side-effect free: no session, message or file is created here.
/// Every rejection returns a clean user-facing message.
pub fn parse_session_import(json: &str) -> Result<ParsedSessionImport, TransferError> {
    Ok(parse_native(json)?.parsed)
}

fn parse_native(json: &str) -> Result<ImportInput, TransferError> {
    if json.trim().is_empty() {
        return Err(invalid("the session file is empty"));
    }
    if json.len() > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    let envelope: ImportEnvelope = serde_json::from_str(json).map_err(|error| {
        use serde_json::error::Category;
        // Data errors may quote arbitrary values, including an entire private
        // attachment. Only report the parser's numeric location.
        const INVALID: &str = "this file is not a valid TruongCode session export";
        match error.classify() {
            Category::Syntax | Category::Eof => invalid("the session file is not valid JSON"),
            _ if error.line() > 0 && error.column() > 0 => invalid(format!(
                "{INVALID} at line {} column {}",
                error.line(),
                error.column()
            )),
            _ => invalid(INVALID),
        }
    })?;
    // Keep this specific diagnostic without inspecting a serde error string.
    if envelope.info.is_some() {
        return Err(invalid(format!(
            "this file is not a valid TruongCode session export: {MIXED_EXPORT}"
        )));
    }

    if envelope.messages.len() > MAX_IMPORT_MESSAGES {
        return Err(invalid(format!(
            "the session export has too many messages ({}, limit {MAX_IMPORT_MESSAGES})",
            envelope.messages.len()
        )));
    }
    let total_parts: usize = envelope
        .messages
        .iter()
        .filter_map(|message| message.parts.as_ref())
        .map(Vec::len)
        .sum();
    if total_parts > MAX_IMPORT_TOTAL_PARTS {
        return Err(invalid(format!(
            "the session export has too many message parts ({total_parts}, limit {MAX_IMPORT_TOTAL_PARTS})"
        )));
    }
    for (index, message) in envelope.messages.iter().enumerate() {
        if message.parts.is_none() && (message.text.is_some() || message.content.is_some()) {
            return Err(invalid(format!(
                "message {} has text or content but no parts array. Choose a complete session export.",
                index + 1
            )));
        }
        let count = message.parts.as_ref().map_or(0, Vec::len);
        if count > MAX_IMPORT_PARTS_PER_MESSAGE {
            return Err(invalid(format!(
                "message {} has too many parts ({count}, limit {MAX_IMPORT_PARTS_PER_MESSAGE})",
                index + 1
            )));
        }
    }

    if envelope
        .session
        .created_at
        .is_some_and(|value| !valid_import_timestamp(value))
        || envelope
            .session
            .updated_at
            .is_some_and(|value| !valid_import_timestamp(value))
    {
        return Err(invalid(
            "the session export has an invalid session timestamp",
        ));
    }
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

    let mut supplied_times = Vec::with_capacity(envelope.messages.len());
    let mut messages: Vec<ImportedMessage> = Vec::with_capacity(envelope.messages.len());
    for (index, message) in envelope.messages.into_iter().enumerate() {
        let position = index + 1;
        supplied_times.push(message.created_at.is_some());
        let created_at = match message.created_at {
            Some(value) if !valid_import_timestamp(value) => {
                return Err(invalid(format!(
                    "message {position} has an invalid timestamp"
                )))
            }
            Some(value) => value,
            None => now_millis(),
        };
        let mut parts = message.parts.unwrap_or_default();
        validate_parts(position, message.role, &mut parts, &id_map)?;
        messages.push(ImportedMessage {
            id: new_ids[index],
            role: message.role,
            parts,
            created_at,
        });
    }

    Ok(ImportInput {
        parsed: ParsedSessionImport {
            title: sanitize_import_title(
                envelope.session.title.as_deref().unwrap_or_default(),
                messages.is_empty(),
            ),
            mode,
            model_id,
            messages,
        },
        supplied_times,
        redacted_only: false,
    })
}

/// Sanitize the exported title: control characters become spaces, whitespace is
/// collapsed, the result is trimmed and capped at [`TITLE_MAX_CHARS`]. An
/// empty/control-only title becomes `"Imported session"`.
fn sanitize_import_title(raw: &str, empty_chat: bool) -> String {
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
    // Desktop startup can prune an empty chat with the default title.
    if trimmed.is_empty() || (empty_chat && trimmed.eq_ignore_ascii_case("untitled")) {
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
    validate_parts_with_recordings(position, role, parts, id_map, |mime, data| {
        opencode_core::recording::validate_recording_payload(mime, data)
    })
}

// Only the OpenCode importer needs to normalize foreign recording MIME
// spellings. Keep owner, count and combined budget checks in one place
// and decode each payload once, after checking the attachment count.
fn validate_parts_with_recordings(
    position: usize,
    role: Role,
    parts: &mut [MessagePart],
    id_map: &HashMap<Uuid, Uuid>,
    check_recording: fn(
        &mut String,
        &str,
    ) -> Result<usize, opencode_core::recording::RecordingError>,
) -> Result<(), TransferError> {
    let count = parts
        .iter()
        .filter(|part| {
            matches!(
                part,
                MessagePart::Image { .. }
                    | MessagePart::Document { .. }
                    | MessagePart::Recording { .. }
            )
        })
        .count();
    if count > MAX_USER_ATTACHMENTS {
        return Err(invalid(format!(
            "message {position} has too many attachments ({count}, limit {MAX_USER_ATTACHMENTS})"
        )));
    }
    let mut recordings = 0;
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
            MessagePart::Recording {
                media_type,
                data,
                name,
            } => {
                use opencode_core::recording::{sanitize_recording_name, MAX_MESSAGE_RECORDINGS};
                if role != Role::User {
                    return Err(invalid(format!("message {position} has an invalid recording attachment: only user messages can contain recordings")));
                }
                recordings += 1;
                if recordings > MAX_MESSAGE_RECORDINGS {
                    return Err(invalid(format!("message {position} has too many recordings ({recordings}, limit {MAX_MESSAGE_RECORDINGS})")));
                }
                *media_type = media_type.trim().to_ascii_lowercase();
                total_bytes += check_recording(media_type, data).map_err(|error| {
                    invalid(format!(
                        "message {position} has an invalid recording attachment: {error}"
                    ))
                })?;
                *name = Some(sanitize_recording_name(media_type, name.as_deref()));
            }
            MessagePart::ToolCall { call_id, name, .. } => {
                validate_identifier(position, "tool call id", call_id)?;
                validate_identifier(position, "tool name", name)?;
            }
            MessagePart::ToolResult {
                call_id,
                name,
                images,
                cancelled,
                is_error,
                truncated,
                ..
            } => {
                validate_identifier(position, "tool call id", call_id)?;
                validate_identifier(position, "tool name", name)?;
                if *cancelled && (!*is_error || *truncated || !images.is_empty()) {
                    return Err(invalid(format!(
                        "message {position} has an invalid tool cancellation"
                    )));
                }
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
        repository.import_session_history(new, |session_id| self.into_messages(session_id))
    }

    fn into_messages(self, session_id: Uuid) -> Vec<Message> {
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
    }
}

/// Import a validated payload as a new session in the current workspace.
///
/// The effective model mirrors the desktop T58 rule: the exported `model_id`
/// is used only when it resolves in the current catalog and its provider has a
/// usable key; otherwise the configured current model (build-mode model, else
/// the first catalog model) is used. The effective mode is the exported valid
/// mode, else `build`. An ambiguous model or provider is an error.
///
/// Commit the new session and its messages atomically. A failure while
/// writing any part rolls back the entire conversation.
pub fn import_into_workspace(
    repository: &SqliteRepository,
    workspace_key: &str,
    loaded: &LoadedConfig,
    parsed: ParsedSessionImport,
) -> Result<ImportResult, TransferError> {
    let new_session = destination(workspace_key, loaded, &parsed)?;
    persist_import(repository, &new_session, parsed)
}

fn persist_import(
    repository: &SqliteRepository,
    new_session: &NewSession,
    parsed: ParsedSessionImport,
) -> Result<ImportResult, TransferError> {
    let message_count = parsed.messages.len();
    let part_count = parsed.messages.iter().map(|entry| entry.parts.len()).sum();
    let receipt = parsed.persist(repository, new_session)?;
    Ok(ImportResult {
        session: receipt.root().clone(),
        message_count,
        part_count,
    })
}

fn destination(
    workspace_key: &str,
    loaded: &LoadedConfig,
    parsed: &ParsedSessionImport,
) -> Result<NewSession, TransferError> {
    let mode = parsed.mode.unwrap_or(AgentMode::Build);
    let current_model = current_model_id(loaded).ok_or_else(|| {
        invalid(
            "no model is configured for this workspace: set `default_model` in opencode.toml or configure a model catalog",
        )
    })?;
    let model_id = import_effective_model(loaded, &parsed.model_id, &current_model)?;

    Ok(NewSession::new(workspace_key, model_id)
        .with_mode(mode)
        .with_title(parsed.title.clone()))
}

pub(super) enum ImportOutcome {
    Skipped,
    Created {
        result: ImportResult,
        incomplete: bool,
    },
}

// Resolve once before opening history. The duplicate comparison and the
// eventual insert must use the same effective route, even if a key changes.
pub(super) struct PreparedImport {
    input: ImportInput,
    new: NewSession,
}

impl ImportInput {
    pub(super) fn prepare(
        self,
        workspace_key: &str,
        loaded: &LoadedConfig,
    ) -> Result<PreparedImport, TransferError> {
        let new = destination(workspace_key, loaded, &self.parsed)?;
        Ok(PreparedImport { input: self, new })
    }
}

impl PreparedImport {
    pub(super) fn commit(
        self,
        repository: &SqliteRepository,
        skip_existing: bool,
    ) -> Result<ImportOutcome, TransferError> {
        let Self { input, new } = self;
        let ImportInput {
            parsed,
            supplied_times,
            redacted_only,
        } = input;
        // Two sanitized transfers can have identical public shapes even
        // when the underlying conversations have no messages in common.
        if !skip_existing || redacted_only {
            let result = persist_import(repository, &new, parsed)?;
            return Ok(ImportOutcome::Created {
                result,
                incomplete: skip_existing,
            });
        }
        let message_count = parsed.messages.len();
        let part_count = parsed.messages.iter().map(|entry| entry.parts.len()).sum();
        match repository
            .import_session_unless_identical(&new, &supplied_times, |id| parsed.into_messages(id))?
        {
            CheckedImport::Skipped => Ok(ImportOutcome::Skipped),
            CheckedImport::Created { review, incomplete } => Ok(ImportOutcome::Created {
                result: ImportResult {
                    session: review.root().clone(),
                    message_count,
                    part_count,
                },
                incomplete,
            }),
        }
    }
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

/// Select an import route for a running workspace. A desktop runtime may
/// predate an edit to the catalog. Do not inspect keys against that stale
/// catalog or activate the imported chat on a newly configured provider.
pub fn live_import_model(
    loaded: &LoadedConfig,
    requested: &str,
    current: &str,
) -> Result<String, TransferError> {
    let check = || {
        if crate::runtime::offline_catalog(&loaded.paths).as_ref() == Some(&loaded.catalog) {
            Ok(())
        } else {
            Err(invalid(
                "The model catalog changed or is unavailable. Reload the workspace and retry the import.",
            ))
        }
    };
    check()?;
    let choice = import_effective_model(loaded, requested, current)?;
    check()?;
    Ok(choice)
}

fn import_route<'a>(
    loaded: &'a LoadedConfig,
    id: &str,
) -> Result<Option<ResolvedModel<'a>>, TransferError> {
    match loaded.resolve_model(id) {
        Ok(route) => Ok(Some(route)),
        Err(ConfigError::UnknownModel { .. } | ConfigError::UnknownProvider { .. }) => Ok(None),
        Err(ConfigError::AmbiguousModel | ConfigError::AmbiguousProvider) => Err(invalid(
            "Cannot import this chat. Correct duplicate model or provider IDs in the catalog and retry.",
        )),
        Err(_) => Err(invalid("Cannot check the model catalog for this import.")),
    }
}

/// Resolve imported history using literal local model IDs, including retired
/// models for display. Never interpret an exported ID as CLI selection syntax.
/// Keep the current route for missing models or keys. A conflicting ID cannot
/// safely identify either a credential or a fallback.
fn import_effective_model(
    loaded: &LoadedConfig,
    requested: &str,
    current: &str,
) -> Result<String, TransferError> {
    let requested = requested.trim();
    let source = if requested.is_empty() || requested == current {
        None
    } else {
        import_route(loaded, requested)?
    };
    if let Some(route) = source {
        if loaded
            .resolve_api_key_for_provider(&route.provider.id)
            .is_ok()
        {
            return Ok(route.model.id.clone());
        }
    }
    import_route(loaded, current)?
        .map(|route| route.model.id.clone())
        .ok_or_else(|| invalid("Cannot import this chat. Configure an available model and retry."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::document::MAX_DOCUMENT_BYTES;
    use opencode_core::image::encode_base64;

    #[test]
    fn cancelled_calls_round_trip_but_cannot_claim_success_or_carry_artifacts() {
        use serde_json::json;
        let mut payload = json!({
            "session": {"created_at": 0, "updated_at": 1},
            "messages": [
                {"role":"user", "created_at":0, "parts":[{"type":"text","text":"run"}]},
                {"role":"tool", "created_at":1, "parts":[{}]}
            ]
        });
        let index = 0;
        let part = MessagePart::cancelled_tool_result("call-1", "write", "Cancelled by user");
        payload["messages"][1]["parts"][index] = json!(part);
        let parsed = parse_session_import(&payload.to_string()).expect("valid cancelled receipt");
        assert_eq!(parsed.messages[1].parts[index], part);
        for (field, value) in [
            ("is_error", json!(false)),
            ("truncated", json!(true)),
            ("images", json!([{"media_type":"image/png", "data":"AA=="}])),
        ] {
            let mut invalid = payload.clone();
            invalid["messages"][1]["parts"][index][field] = value;
            let error = parse_session_import(&invalid.to_string())
                .expect_err("invalid receipt")
                .to_string();
            assert!(error.contains("invalid tool cancellation"), "{error}");
        }
    }

    #[test]
    fn portable_session_dates_stay_in_the_shared_date_range() {
        use serde_json::json;
        let last = 8_640_000_000_000_000_i64;
        let payload = json!({
            "session": {"created_at": 0, "updated_at": last},
            "messages": [
                {"role":"user", "created_at":0, "parts":[{"type":"text","text":"first"}]},
                {"role":"assistant", "created_at":last, "parts":[{"type":"text","text":"last"}]}
            ]
        });
        let imported = parse_session_import(&payload.to_string()).expect("range endpoints");
        assert_eq!(imported.messages[0].created_at, 0);
        assert_eq!(imported.messages[1].created_at, last);
        for key in [
            "/session/created_at",
            "/session/updated_at",
            "/messages/1/created_at",
        ] {
            for invalid in [-1, last + 1, i64::MAX] {
                let mut payload = payload.clone();
                *payload.pointer_mut(key).expect("known property") = json!(invalid);
                let message = parse_session_import(&payload.to_string())
                    .expect_err("out of range")
                    .to_string();
                assert!(
                    message.contains("invalid") && message.contains("timestamp"),
                    "{key}: {message}"
                );
            }
        }
    }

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
        let session = repo.get_session(session.id).unwrap().unwrap();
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

    #[test]
    fn final_answer_does_not_replace_a_path_created_during_the_turn() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap().join("answer.txt");
        let target = OutputTarget::select_answer(&path).unwrap();
        std::fs::write(&path, "writer").unwrap();
        assert!(target.write_new(b"private response").is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "writer");
    }

    #[test]
    fn recording_output_rechecks_the_chosen_directory_and_never_replaces_a_file() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("selected");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("archive.json");
        for bad in [
            "-",
            "movie.webm",
            "stream:webm.json",
            "archive.json/",
            "archive\n.json",
        ] {
            assert!(
                OutputTarget::select_recording(&folder.join(bad)).is_err(),
                "{bad:?}"
            );
        }
        let race = OutputTarget::select_recording(&path).unwrap();
        std::fs::write(&path, b"existing").unwrap();
        assert!(race.write_new(b"other").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"existing");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = folder.join("link.json");
            symlink(&path, &link).unwrap();
            assert!(OutputTarget::select_recording(&link).is_err());
            let dangling = folder.join("missing.json");
            symlink(folder.join("no-file"), &dangling).unwrap();
            assert!(OutputTarget::select_recording(&dangling).is_err());
            let alias = temp.path().join("redirect");
            symlink(&folder, &alias).unwrap();
            assert!(OutputTarget::select_recording(&alias.join("new.json")).is_err());
            let moved = OutputTarget::select_recording(&folder.join("new.json")).unwrap();
            let old = temp.path().join("old");
            std::fs::rename(&folder, &old).unwrap();
            std::fs::create_dir(&folder).unwrap();
            assert!(moved.write_new(b"blocked").is_err());
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
            assert!(!old.join("new.json").exists());
        }
    }

    #[test]
    fn recording_exports_bind_the_exact_row_and_limit_serialized_output() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db
            .create_session(&NewSession::new("workspace", "model"))
            .unwrap();
        let clip = MessagePart::recording(
            "audio/wav",
            encode_base64(crate::cli::attachments::recording_fixture::WAVE),
            Some("a.wav".into()),
        );
        db.append_message(&Message::new(row.id, Role::User, vec![clip], 100))
            .unwrap();
        let current = db.get_session(row.id).unwrap().unwrap();
        let stale = SessionRecord {
            title: "stale".into(),
            ..current.clone()
        };
        assert!(
            matches!(export_history(&db,&stale,true),Err(TransferError::Invalid(error)) if error==EXPORT_CHANGED)
        );
        assert!(
            matches!(export_session_json(&db,&current),Err(TransferError::Invalid(error)) if error==RECORDING_CHOICE)
        );
        assert_eq!(
            export_history(&db, &current, true).unwrap().messages.len(),
            1
        );
        let mut body = RecordingBuffer::default();
        body.0.resize(MAX_SESSION_IMPORT_BYTES - 1, 0);
        assert!(std::io::Write::write_all(&mut body, b"XX").is_err());
        assert_eq!(body.0.len(), MAX_SESSION_IMPORT_BYTES - 1);
        std::io::Write::write_all(&mut body, b"\n").unwrap();
        assert!(std::io::Write::write_all(&mut body, b"\n").is_err());
    }
}
