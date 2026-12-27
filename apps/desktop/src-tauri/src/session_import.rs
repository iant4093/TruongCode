//! Import an exported session JSON payload as a brand-new session (T58).
//!
//! The export format is [`crate::dto::SessionExport`] (T20): a `session` object,
//! a `workspace_path` string and a `messages` array whose parts use the frozen
//! [`MessagePart`] JSON. Import is deliberately **new-session-only**:
//!
//! * the imported session always gets a fresh UUID (the source `session.id` and
//!   `parent_id` are validated if present but ignored; imported sessions are
//!   top-level), belongs to the **current workspace** (the source
//!   `workspace_path` is ignored, so a session from another project imports
//!   into the one that is open), and never overwrites an existing row;
//! * every message gets a fresh UUID and is appended in export order;
//!   `compaction.compacted_up_to_message_id` pointers are remapped to the new
//!   ids when the target is part of the export (unknown pointers are left
//!   unchanged, like `fork_session`); all other parts round-trip verbatim —
//!   text, reasoning + signature, tool calls/results, inline images, PDF
//!   documents and step metadata;
//! * message `created_at` timestamps are preserved (missing → now); the new
//!   session row uses `now` for `created_at`/`updated_at` so it lands at the
//!   top of recent sessions;
//! * the exported title is sanitized (control characters → spaces, whitespace
//!   collapsed, capped at [`SESSION_TITLE_MAX_CHARS`]); an empty title becomes
//!   `"Imported session"`. The exported `mode` is used when it is a valid
//!   `build`/`plan`/`explore` mode, otherwise the current mode is used. The
//!   exported `model_id` is used only when it resolves in the current catalog
//!   **and** its provider has a usable key; otherwise the current model is
//!   used. The resulting `WorkspaceSnapshot` reports the effective mode/model;
//! * everything is validated **before** any row is created, and a failure while
//!   writing messages or activating the session deletes the partial session
//!   (cascade), so invalid input never leaves a half-imported thread behind;
//! * image, PDF and recording parts are validated with the same attachment rules
//!   as `send_prompt`: allowed image MIME + magic/signature agreement, PDF
//!   `application/pdf` only with `%PDF-` magic, strict padded base64, ≤ 4
//!   images, ≤ 8 attachments total, ≤ 8 MiB/16 MiB image caps, ≤ 16 MiB per
//!   PDF and ≤ 20 MiB combined per message; display names are sanitized to
//!   basenames (PDF names fall back to `document.pdf`). Attachment bytes are
//!   inline (never paths), so an export cannot reference files outside the
//!   workspace/attachments directory; no arbitrary path is written.
//!
//! Caps: [`MAX_SESSION_IMPORT_BYTES`] (32 MiB, aligned with the T20 export
//! writer so an image-bearing export can be re-imported), up to
//! [`MAX_IMPORT_MESSAGES`] messages, [`MAX_IMPORT_PARTS_PER_MESSAGE`] parts per
//! message and [`MAX_IMPORT_TOTAL_PARTS`] parts in total. Unknown JSON fields
//! are ignored so future exports stay readable; invalid roles, part types,
//! UUIDs, timestamps, image payloads and over-limit counts are rejected with
//! clean user-facing messages.

use std::collections::HashMap;
use std::fs;
#[cfg(test)]
use std::fs::File;
use std::path::Path;

use serde::Deserialize;
use uuid::Uuid;

use opencode_core::agent::UserAttachment;
use opencode_core::message::{MessagePart, Role};
use opencode_core::mode::AgentMode;
use opencode_core::now_millis;

use crate::app::SESSION_TITLE_MAX_CHARS;
use crate::attachments::{
    sanitize_display_name, validate_attachments_owned, AttachmentInput, ERR_ATTACHMENTS_TOO_LARGE,
    ERR_ATTACHMENT_TYPE, ERR_IMAGE_TOO_LARGE, ERR_IMAGE_TYPE, ERR_PDF_TOO_LARGE,
    ERR_TOO_MANY_ATTACHMENTS, ERR_TOO_MANY_IMAGES, ERR_TOTAL_TOO_LARGE,
};
use crate::export_file::MAX_SESSION_EXPORT_BYTES;

/// Maximum accepted import payload (32 MiB), aligned with the T20 export cap.
pub const MAX_SESSION_IMPORT_BYTES: usize = MAX_SESSION_EXPORT_BYTES;
/// Maximum number of messages accepted in one import.
pub const MAX_IMPORT_MESSAGES: usize = 10_000;
/// Maximum number of parts accepted on one imported message.
pub const MAX_IMPORT_PARTS_PER_MESSAGE: usize = 2_000;
/// Maximum number of parts accepted across the whole import.
pub const MAX_IMPORT_TOTAL_PARTS: usize = 100_000;
/// Longest tool call id / tool name accepted verbatim.
const MAX_TOOL_IDENTIFIER_CHARS: usize = 200;
/// Longest model id accepted from the export (longer ids fall back to current).
const MAX_MODEL_ID_CHARS: usize = 200;

// Both native formats finish validation before entering the same guarded
// session creation path. The parsers themselves remain explicit and separate.
use opencode_tui::cli::transfer::valid_import_timestamp;
pub use opencode_tui::cli::transfer::{ImportedMessage, ParsedSessionImport};

/// The destination shown when a session picker opened, including a fresh draft.
#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    pub workspace_path: String,
    pub session_id: Option<Uuid>,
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

// Only omission defaults to None. Explicit null is still a supplied field
// for IgnoredAny, and is an invalid parts array for Vec<MessagePart>.
fn supplied<'de, D, T>(value: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(value).map(Some)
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

/// User-facing error for a payload above [`MAX_SESSION_IMPORT_BYTES`].
fn too_large() -> String {
    format!(
        "The session file is too large to import ({} MiB limit).",
        MAX_SESSION_IMPORT_BYTES / (1024 * 1024)
    )
}

/// Validate and normalize an exported session JSON payload.
///
/// Pure and side-effect free: no session, message or file is created here.
/// Every rejection returns a clean user-facing message.
pub fn parse_session_import(json: &str) -> Result<ParsedSessionImport, String> {
    if json.trim().is_empty() {
        return Err("The session file is empty.".to_owned());
    }
    if json.len() > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    let envelope: ImportEnvelope = serde_json::from_str(json).map_err(|error| {
        use serde_json::error::Category;
        match error.classify() {
            Category::Syntax | Category::Eof => "The session file is not valid JSON.".to_owned(),
            // Serde data errors can quote untrusted input, including a
            // misplaced recording payload or a private file path.
            _ => "This file is not a valid TruongCode session export.".to_owned(),
        }
    })?;

    if envelope.messages.len() > MAX_IMPORT_MESSAGES {
        return Err(format!(
            "The session export has too many messages ({}, limit {}).",
            envelope.messages.len(),
            MAX_IMPORT_MESSAGES
        ));
    }
    let total_parts: usize = envelope
        .messages
        .iter()
        .filter_map(|message| message.parts.as_ref())
        .map(Vec::len)
        .sum();
    if total_parts > MAX_IMPORT_TOTAL_PARTS {
        return Err(format!(
            "The session export has too many message parts ({total_parts}, limit {MAX_IMPORT_TOTAL_PARTS})."
        ));
    }
    for (index, message) in envelope.messages.iter().enumerate() {
        if message.parts.is_none() && (message.text.is_some() || message.content.is_some()) {
            return Err(format!(
                "Message {} has text or content but no parts array. Choose a complete session export.",
                index + 1
            ));
        }
        let count = message.parts.as_ref().map_or(0, Vec::len);
        if count > MAX_IMPORT_PARTS_PER_MESSAGE {
            return Err(format!(
                "Message {} has too many parts ({count}, limit {MAX_IMPORT_PARTS_PER_MESSAGE}).",
                index + 1
            ));
        }
    }

    // Session metadata: tolerate missing/unknown fields, validate what is used.
    if envelope
        .session
        .created_at
        .is_some_and(|value| !valid_import_timestamp(value))
        || envelope
            .session
            .updated_at
            .is_some_and(|value| !valid_import_timestamp(value))
    {
        return Err("The session export has an invalid session timestamp.".to_owned());
    }
    let mode = envelope
        .session
        .mode
        .as_deref()
        .map(str::trim)
        .and_then(|raw| raw.parse::<AgentMode>().ok());
    let model_id = sanitize_model_id(envelope.session.model_id.as_deref());

    // Fresh message ids + old -> new map for compaction pointers.
    let mut id_map: HashMap<Uuid, Uuid> = HashMap::new();
    let mut new_ids: Vec<Uuid> = Vec::with_capacity(envelope.messages.len());
    for message in &envelope.messages {
        let new_id = Uuid::new_v4();
        if let Some(old_id) = message.id {
            if id_map.insert(old_id, new_id).is_some() {
                return Err(
                    "The session export contains duplicate message ids and cannot be imported."
                        .to_owned(),
                );
            }
        }
        new_ids.push(new_id);
    }

    let mut messages: Vec<ImportedMessage> = Vec::with_capacity(envelope.messages.len());
    for (index, message) in envelope.messages.into_iter().enumerate() {
        let position = index + 1;
        let created_at = match message.created_at {
            Some(value) if !valid_import_timestamp(value) => {
                return Err(format!("Message {position} has an invalid timestamp."))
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

    Ok(ParsedSessionImport {
        title: sanitize_import_title(
            envelope.session.title.as_deref().unwrap_or_default(),
            messages.is_empty(),
        ),
        mode,
        model_id,
        messages,
    })
}

/// Sanitize the exported title: control characters become spaces, whitespace is
/// collapsed, the result is trimmed and capped at [`SESSION_TITLE_MAX_CHARS`].
/// An empty/control-only title becomes `"Imported session"`.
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
    let capped: String = collapsed.chars().take(SESSION_TITLE_MAX_CHARS).collect();
    let trimmed = capped.trim();
    // Desktop startup can prune an empty chat with the default title.
    if trimmed.is_empty() || (empty_chat && trimmed.eq_ignore_ascii_case("untitled")) {
        "Imported session".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Keep a usable exported model id; control characters, blanks and
/// over-long ids fall back to the current model.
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

/// Validate every part of one message and remap compaction pointers.
fn validate_parts(
    position: usize,
    role: Role,
    parts: &mut [MessagePart],
    id_map: &HashMap<Uuid, Uuid>,
) -> Result<(), String> {
    let mut attachments: Vec<AttachmentInput> = Vec::new();
    let mut attachment_positions: Vec<usize> = Vec::new();
    for (index, part) in parts.iter_mut().enumerate() {
        match part {
            MessagePart::Recording { .. } if role != Role::User => {
                return Err(format!("Message {position} has an invalid recording. Only user messages can contain recordings."));
            }
            MessagePart::Document { .. } if role != Role::User => {
                return Err(format!("Message {position} has an invalid PDF attachment. Only user messages can contain documents."));
            }
            MessagePart::Image {
                media_type,
                data,
                name,
            }
            | MessagePart::Recording {
                media_type,
                data,
                name,
            }
            | MessagePart::Document {
                media_type,
                data,
                name,
            } => {
                // The host validates MIME + bytes. Also check its result
                // against the declared message part kind before accepting it.
                attachments.push(AttachmentInput {
                    media_type: std::mem::take(media_type),
                    name: name.take(),
                    data: std::mem::take(data),
                });
                attachment_positions.push(index);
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
                    return Err(format!(
                        "Message {position} has an invalid tool cancellation"
                    ));
                }
                // T75: tool-result images are untrusted like user attachments:
                // same allowed MIME types, strict base64, magic-byte match and
                // 4 images / 4 MiB each / 8 MiB total caps.
                if !images.is_empty() {
                    opencode_core::image::validate_tool_result_images(images).map_err(|error| {
                        format!("Message {position} has an invalid tool-result image: {error}")
                    })?;
                    for image in images.iter_mut() {
                        image.media_type = image.media_type.trim().to_ascii_lowercase();
                        image.name = sanitize_display_name(image.name.as_deref());
                    }
                }
            }
            MessagePart::StepMeta {
                model_id, cost_usd, ..
            } => {
                validate_identifier(position, "step model id", model_id)?;
                if !cost_usd.is_finite() || *cost_usd < 0.0 {
                    return Err(format!(
                        "Message {position} has an invalid step cost in its metadata."
                    ));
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
                return Err("Session imports cannot contain private provider data.".into())
            }
            MessagePart::Text { .. } | MessagePart::Reasoning { .. } => {}
        }
    }
    if !attachments.is_empty() {
        let validated = validate_attachments_owned(attachments).map_err(|error| {
            format!(
                "Message {position} has an invalid {}: {error}",
                attachment_error_label(&error)
            )
        })?;
        for (part_index, attachment) in attachment_positions.into_iter().zip(validated) {
            parts[part_index] = match (&parts[part_index], attachment) {
                (MessagePart::Image { .. }, UserAttachment::Image(image)) => {
                    MessagePart::image(image.media_type, image.data, image.name)
                }
                (MessagePart::Recording { .. }, UserAttachment::Recording(recording)) => {
                    MessagePart::recording(recording.media_type, recording.data, recording.name)
                }
                (MessagePart::Document { .. }, UserAttachment::Document(document)) => {
                    MessagePart::document(document.media_type, document.data, document.name)
                }
                _ => {
                    return Err(format!(
                        "Message {position} has an invalid attachment. Its declared part type does not match its media type."
                    ));
                }
            };
        }
    }
    Ok(())
}

/// Label used in the "Message N has an invalid ..." import error. Image copy
/// (T34/T58) is kept stable for image-only failures; PDF and combined-cap
/// failures get their own honest label.
fn attachment_error_label(error: &str) -> &'static str {
    use crate::attachments::recording;
    if matches!(
        error,
        recording::INVALID | recording::TOO_LARGE | recording::TOO_MANY
    ) {
        "recording"
    } else if error == ERR_PDF_TOO_LARGE || error.starts_with("PDF ") {
        "PDF attachment"
    } else if error == ERR_IMAGE_TYPE
        || error == ERR_IMAGE_TOO_LARGE
        || error == ERR_TOO_MANY_IMAGES
        || error == ERR_TOTAL_TOO_LARGE
        || error.starts_with("Image ")
    {
        "image attachment"
    } else if error == ERR_ATTACHMENT_TYPE
        || error == ERR_TOO_MANY_ATTACHMENTS
        || error == ERR_ATTACHMENTS_TOO_LARGE
    {
        "attachment"
    } else {
        "image attachment"
    }
}

/// Tool ids / names / step model ids must be non-empty and bounded.
fn validate_identifier(position: usize, label: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!(
            "Message {position} has an empty {label} and cannot be imported."
        ));
    }
    if value.chars().count() > MAX_TOOL_IDENTIFIER_CHARS {
        return Err(format!(
            "Message {position} has a {label} longer than {MAX_TOOL_IDENTIFIER_CHARS} characters."
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(format!(
            "Message {position} has a {label} containing control characters."
        ));
    }
    Ok(())
}

/// Read a user-selected session export file with strict, bounded validation.
///
/// The path must be absolute, point at an existing regular `.json` file and the
/// payload must fit in [`MAX_SESSION_IMPORT_BYTES`] (checked from metadata and
/// enforced again on the bounded read). This is read-only: import never writes
/// to the selected path and no generic filesystem plugin is involved.
pub fn read_session_import_file(raw_path: &str) -> Result<String, String> {
    if raw_path.trim().is_empty() {
        return Err("Choose a session JSON file to import.".to_owned());
    }
    if raw_path.contains('\0') {
        return Err("The session file path is invalid.".to_owned());
    }
    let path = Path::new(raw_path);
    if !path.is_absolute() {
        return Err("Choose an absolute path to a session JSON file.".to_owned());
    }
    match path.extension() {
        Some(extension) if extension.eq_ignore_ascii_case("json") => {}
        _ => return Err("Choose a .json session export file to import.".to_owned()),
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || opencode_tools::path_guard::validate_windows_input(path, path).is_err()
        {
            return Err("Choose a local session JSON file.".to_owned());
        }
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("Could not read the session file: {error}"))?;
    if metadata.is_dir() {
        return Err("Cannot import a folder; choose a .json session export file.".to_owned());
    }
    if !metadata.is_file() {
        return Err("Cannot import from that path: it is not a regular file.".to_owned());
    }
    if metadata.len() > MAX_SESSION_IMPORT_BYTES as u64 {
        return Err(too_large());
    }
    let bytes = opencode_tui::cli::transfer::read_import_bytes(path)
        .ok_or("Could not read the session file. Choose a regular, unlinked file.")?;
    if bytes.len() > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    String::from_utf8(bytes).map_err(|_| "The session file is not valid UTF-8.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn tiny_png_base64() -> String {
        // 1x1 transparent PNG (valid signature + IHDR), standard padded base64.
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==".to_owned()
    }

    fn export_json() -> Value {
        json!({
            "session": {
                "id": "11111111-1111-4111-8111-111111111111",
                "parent_id": null,
                "title": "Round trip  session ",
                "mode": "plan",
                "model_id": "cheap-model",
                "created_at": 1_700_000_000_000_i64,
                "updated_at": 1_700_000_000_500_i64
            },
            "workspace_path": "/some/other/project",
            "messages": [
                {
                    "id": "22222222-2222-4222-8222-222222222222",
                    "session_id": "11111111-1111-4111-8111-111111111111",
                    "role": "user",
                    "created_at": 1_700_000_000_100_i64,
                    "parts": [
                        { "type": "text", "text": "look at this" },
                        { "type": "image", "media_type": "image/png", "data": tiny_png_base64(), "name": "shot.png" }
                    ]
                },
                {
                    "id": "33333333-3333-4333-8333-333333333333",
                    "session_id": "11111111-1111-4111-8111-111111111111",
                    "role": "assistant",
                    "created_at": 1_700_000_000_200_i64,
                    "parts": [
                        { "type": "reasoning", "text": "thinking", "signature": "sig-1" },
                        { "type": "tool_call", "call_id": "call-1", "name": "write", "arguments": { "path": "a.txt", "content": "hi" } },
                        { "type": "tool_result", "call_id": "call-1", "name": "write", "output": "Wrote a.txt", "is_error": false, "truncated": false },
                        { "type": "step_meta", "model_id": "cheap-model", "input_tokens": 10, "output_tokens": 5, "cache_read_tokens": 2, "cache_write_tokens": 1, "cost_usd": 0.001 },
                        { "type": "compaction", "summary": "summary of earlier", "compacted_up_to_message_id": "22222222-2222-4222-8222-222222222222" },
                        { "type": "text", "text": "done" }
                    ]
                }
            ],
            "future_unknown_field": { "tolerated": true }
        })
    }

    #[test]
    fn imported_title_fallback_is_limited_to_empty_default_chats() {
        for (title, messages, expected) in [
            (" \tUnTitLed\n ", json!([]), "Imported session"),
            (" Untitled notes ", json!([]), "Untitled notes"),
            (
                " \tUnTitLed\n ",
                json!([{"role":"user","parts":[]}]),
                "UnTitLed",
            ),
        ] {
            let payload = json!({"session":{"title":title},"messages":messages});
            let parsed = parse_session_import(&payload.to_string()).unwrap();
            assert_eq!(parsed.title, expected);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_empty_chats_survive_desktop_cleanup_after_switching_sessions() {
        use crate::{
            app::AppRuntime, bridge::test_support::RecordingSink, tests::WorkspaceFixture,
        };
        let fixture = WorkspaceFixture::new("http://127.0.0.1:9");
        let host =
            AppRuntime::start(fixture.options(), std::sync::Arc::new(RecordingSink::new())).await;
        let mut payload = json!({"session":{"title":"Untitled"},"messages":[]});
        let empty = host
            .import_session_json(&payload.to_string())
            .await
            .unwrap();
        assert!(empty.messages.is_empty());
        let retained = empty.session.unwrap();
        assert_eq!(retained.title, "Imported session");
        payload["messages"] = json!([{"role":"user","parts":[{"type":"text","text":"kept"}]}]);
        let next = host
            .import_session_json(&payload.to_string())
            .await
            .unwrap();
        let current = next.session.unwrap();
        assert_ne!(retained.id, current.id);
        assert_eq!(current.title, "Untitled");
        assert_eq!(next.messages.len(), 1);
        assert_eq!(next.messages[0].parts, vec![MessagePart::text("kept")]);
        assert!(host.list_empty_sessions().await.unwrap().is_empty());
        assert!(host.prune_empty_sessions(&[]).await.unwrap().is_empty());
        assert!(host
            .list_sessions()
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == retained.id));
        host.shutdown().await;
    }

    #[test]
    fn native_parts_are_optional_only_for_messages_without_alternate_content() {
        for parts in [Value::Null, json!({"text":"private"}), json!("private")] {
            let payload = json!({"session":{}, "messages":[{"role":"user","parts":parts}]});
            let error = parse_session_import(&payload.to_string()).unwrap_err();
            assert!(!error.contains("private"));
        }
        let payload = json!({"session":{}, "messages":[
            {"role":"user", "extension":"future"},
            {"role":"assistant", "parts":[], "text":"ignored"},
            {"role":"user", "parts":[{"type":"text","text":"kept"}], "content":["ignored"]}
        ]});
        let parsed = parse_session_import(&payload.to_string()).unwrap();
        assert_eq!(parsed.messages.len(), 3);
        assert!(parsed.messages[0].parts.is_empty() && parsed.messages[1].parts.is_empty());
        assert_eq!(parsed.messages[2].parts, vec![MessagePart::text("kept")]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_import_refuses_unmapped_message_content_before_creating_a_chat() {
        use crate::{
            app::AppRuntime, bridge::test_support::RecordingSink, tests::WorkspaceFixture,
        };
        let fixture = WorkspaceFixture::new("http://127.0.0.1:9");
        let host =
            AppRuntime::start(fixture.options(), std::sync::Arc::new(RecordingSink::new())).await;
        assert!(host.list_sessions().await.unwrap().is_empty());
        for row in [
            json!({"role":"user","text":"private sentence"}),
            json!({"role":"assistant","content":[{"type":"text","text":"private reply"}]}),
            json!({"role":"user","content":null}),
        ] {
            let payload = json!({"session":{}, "messages":[{"role":"user","parts":[]},row]});
            let error = host
                .import_session_json(&payload.to_string())
                .await
                .unwrap_err();
            assert!(error.contains("Message 2 has text or content but no parts array"));
            assert!(!error.contains("private"));
            assert!(host.list_sessions().await.unwrap().is_empty());
        }
        host.shutdown().await;
    }

    #[test]
    fn provider_replay_is_private_to_local_storage_on_desktop() {
        let mut payload = export_json();
        let private = MessagePart::ProviderReplay(opencode_core::ProviderReplay {
            provider: "adapter".into(),
            data: json!({"encrypted":"opaque"}),
        });
        let message = opencode_core::Message::new(
            Uuid::nil(),
            Role::Assistant,
            vec![private.clone(), MessagePart::text("answer")],
            123,
        );
        assert_eq!(
            crate::dto::MessageDto::from(&message).parts,
            vec![MessagePart::text("answer")]
        );
        payload["messages"][1]["parts"][0] = serde_json::to_value(private).unwrap();
        let error = parse_session_import(&payload.to_string()).unwrap_err();
        assert!(error.contains("private provider data"));
    }

    #[test]
    fn export_payload_round_trips_all_part_kinds_with_new_ids() {
        let parsed = parse_session_import(&export_json().to_string()).expect("valid export");
        assert_eq!(parsed.title, "Round trip session");
        assert_eq!(parsed.mode, Some(AgentMode::Plan));
        assert_eq!(parsed.model_id, "cheap-model");
        assert_eq!(parsed.messages.len(), 2);

        let user = &parsed.messages[0];
        assert_ne!(
            user.id.to_string(),
            "22222222-2222-4222-8222-222222222222",
            "message ids are always fresh"
        );
        assert_eq!(user.role, Role::User);
        assert_eq!(user.created_at, 1_700_000_000_100);
        assert_eq!(
            user.parts,
            vec![
                MessagePart::text("look at this"),
                MessagePart::image("image/png", tiny_png_base64(), Some("shot.png".to_owned())),
            ]
        );

        let assistant = &parsed.messages[1];
        assert_ne!(
            assistant.id.to_string(),
            "33333333-3333-4333-8333-333333333333"
        );
        assert_eq!(assistant.role, Role::Assistant);
        assert_eq!(assistant.created_at, 1_700_000_000_200);
        assert_eq!(assistant.parts.len(), 6);
        assert!(matches!(
            &assistant.parts[0],
            MessagePart::Reasoning { text, signature: Some(signature) }
                if text == "thinking" && signature == "sig-1"
        ));
        assert!(matches!(
            &assistant.parts[1],
            MessagePart::ToolCall { call_id, name, arguments }
                if call_id == "call-1" && name == "write" && arguments["path"] == "a.txt"
        ));
        assert!(matches!(
            &assistant.parts[2],
            MessagePart::ToolResult { call_id, name, output, is_error: false, truncated: false, .. }
                if call_id == "call-1" && name == "write" && output == "Wrote a.txt"
        ));
        assert!(matches!(
            &assistant.parts[3],
            MessagePart::StepMeta { model_id, input_tokens: 10, output_tokens: 5, .. }
                if model_id == "cheap-model"
        ));
        // Compaction pointer follows the remapped fresh user-message id.
        assert!(matches!(
            &assistant.parts[4],
            MessagePart::Compaction { summary, compacted_up_to_message_id }
                if summary == "summary of earlier" && *compacted_up_to_message_id == user.id
        ));
        assert_eq!(assistant.parts[5], MessagePart::text("done"));
        // A second parse assigns different fresh ids and never reuses the source.
        let again = parse_session_import(&export_json().to_string()).expect("second parse");
        assert_ne!(again.messages[0].id, user.id);
    }

    #[test]
    fn compaction_pointers_to_unknown_messages_are_left_unchanged() {
        let mut payload = export_json();
        let unknown = "99999999-9999-4999-8999-999999999999";
        payload["messages"][1]["parts"][4]["compacted_up_to_message_id"] = json!(unknown);
        let parsed = parse_session_import(&payload.to_string()).expect("tolerant");
        match &parsed.messages[1].parts[4] {
            MessagePart::Compaction {
                compacted_up_to_message_id,
                ..
            } => assert_eq!(compacted_up_to_message_id.to_string(), unknown),
            other => panic!("unexpected part {other:?}"),
        }
    }

    #[test]
    fn duplicate_message_ids_are_rejected() {
        let mut payload = export_json();
        payload["messages"][1]["id"] = payload["messages"][0]["id"].clone();
        let error = parse_session_import(&payload.to_string()).expect_err("duplicate ids");
        assert!(error.contains("duplicate message ids"), "{error}");
    }

    #[test]
    fn missing_optional_ids_and_timestamps_are_accepted_with_fresh_ids_and_now() {
        let payload = json!({
            "session": { "title": "bare" },
            "messages": [
                { "role": "user", "parts": [{ "type": "text", "text": "hi" }] }
            ]
        });
        let parsed = parse_session_import(&payload.to_string()).expect("tolerant payload");
        assert_eq!(parsed.title, "bare");
        assert_eq!(parsed.mode, None);
        assert_eq!(parsed.model_id, "");
        assert_eq!(parsed.messages.len(), 1);
        assert!(parsed.messages[0].created_at > 0);
        // Unknown roles and parts are rejected.
        let bad_role = json!({
            "session": { "title": "x" },
            "messages": [{ "role": "wizard", "parts": [] }]
        });
        assert!(parse_session_import(&bad_role.to_string())
            .expect_err("bad role")
            .contains("not a valid TruongCode session export"));
        let bad_part = json!({
            "session": { "title": "x" },
            "messages": [{ "role": "user", "parts": [{ "type": "video", "url": "file:///etc/passwd" }] }]
        });
        assert!(parse_session_import(&bad_part.to_string())
            .expect_err("bad part")
            .contains("not a valid TruongCode session export"));
    }

    #[test]
    fn invalid_json_and_wrong_shapes_are_clean_errors() {
        assert_eq!(
            parse_session_import("").expect_err("empty"),
            "The session file is empty."
        );
        assert_eq!(
            parse_session_import("   \n").expect_err("blank"),
            "The session file is empty."
        );
        assert_eq!(
            parse_session_import("{not json").expect_err("syntax"),
            "The session file is not valid JSON."
        );
        for wrong in [
            "[]",
            "null",
            "\"text\"",
            "{}",
            r#"{"messages":[]}"#,
            r#"{"session":{},"messages":{}}"#,
            r#"{"session":{},"messages":[{"role":"user","parts":[],"id":"not-a-uuid"}]}"#,
        ] {
            let error = parse_session_import(wrong).expect_err("wrong shape");
            assert!(
                error.contains("not a valid TruongCode session export"),
                "{wrong}: {error}"
            );
        }
    }

    #[test]
    fn size_and_count_caps_are_enforced_before_any_write() {
        let oversized = "x".repeat(MAX_SESSION_IMPORT_BYTES + 1);
        let error = parse_session_import(&oversized).expect_err("oversize");
        assert_eq!(
            error,
            "The session file is too large to import (32 MiB limit)."
        );

        let messages: Vec<Value> = (0..=MAX_IMPORT_MESSAGES)
            .map(|_| json!({ "role": "user", "parts": [] }))
            .collect();
        let too_many = json!({ "session": { "title": "many" }, "messages": messages });
        let error = parse_session_import(&too_many.to_string()).expect_err("too many messages");
        assert!(error.contains("too many messages"), "{error}");
        assert!(error.contains("limit 10000"), "{error}");

        let parts: Vec<Value> = (0..=MAX_IMPORT_PARTS_PER_MESSAGE)
            .map(|_| json!({ "type": "text", "text": "x" }))
            .collect();
        let too_many_parts = json!({ "session": { "title": "many" }, "messages": [{ "role": "user", "parts": parts }] });
        let error = parse_session_import(&too_many_parts.to_string()).expect_err("too many parts");
        assert!(error.contains("too many parts"), "{error}");
    }

    #[test]
    fn title_is_sanitized_bounded_and_never_empty() {
        let mut payload = export_json();
        payload["session"]["title"] = json!("\u{0007}  a  b  \n c \u{001b} ");
        let parsed = parse_session_import(&payload.to_string()).expect("title");
        assert_eq!(parsed.title, "a b c");

        payload["session"]["title"] = json!("");
        assert_eq!(
            parse_session_import(&payload.to_string())
                .expect("empty title")
                .title,
            "Imported session"
        );
        payload["session"]["title"] = json!("\u{0000}\u{0001} \t\n");
        assert_eq!(
            parse_session_import(&payload.to_string())
                .expect("control title")
                .title,
            "Imported session"
        );

        payload["session"]["title"] = json!("x".repeat(500));
        let long = parse_session_import(&payload.to_string()).expect("long title");
        assert_eq!(long.title.chars().count(), SESSION_TITLE_MAX_CHARS);

        payload["session"]["title"] =
            json!(format!("{} tail", "é".repeat(SESSION_TITLE_MAX_CHARS)));
        let unicode = parse_session_import(&payload.to_string()).expect("unicode title");
        assert_eq!(unicode.title.chars().count(), SESSION_TITLE_MAX_CHARS);
    }

    #[test]
    fn mode_and_model_fallbacks_are_reported_as_none_or_empty() {
        let mut payload = export_json();
        payload["session"]["mode"] = json!("turbo");
        payload["session"]["model_id"] = json!("   ");
        let parsed = parse_session_import(&payload.to_string()).expect("fallbacks");
        assert_eq!(parsed.mode, None);
        assert_eq!(parsed.model_id, "");

        payload["session"]["mode"] = json!("explore");
        payload["session"]["model_id"] = json!("x".repeat(MAX_MODEL_ID_CHARS + 1));
        let parsed = parse_session_import(&payload.to_string()).expect("fallbacks 2");
        assert_eq!(parsed.mode, Some(AgentMode::Explore));
        assert_eq!(parsed.model_id, "");

        payload["session"]["mode"] = json!("bogus\u{0007}");
        payload["session"]["model_id"] = json!("bad\u{0007}model");
        let parsed = parse_session_import(&payload.to_string()).expect("fallbacks 3");
        assert_eq!(parsed.mode, None);
        assert_eq!(parsed.model_id, "");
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
                let message = parse_session_import(&payload.to_string()).expect_err("out of range");
                assert!(
                    message.contains("invalid") && message.contains("timestamp"),
                    "{key}: {message}"
                );
            }
        }
    }

    #[test]
    fn invalid_timestamps_and_step_metadata_are_rejected() {
        let mut payload = export_json();
        payload["messages"][0]["created_at"] = json!(-1);
        let error = parse_session_import(&payload.to_string()).expect_err("negative message ts");
        assert!(
            error.contains("Message 1 has an invalid timestamp"),
            "{error}"
        );

        let mut payload = export_json();
        payload["session"]["created_at"] = json!(-5);
        let error = parse_session_import(&payload.to_string()).expect_err("negative session ts");
        assert!(error.contains("invalid session timestamp"), "{error}");

        let mut payload = export_json();
        payload["messages"][1]["parts"][3]["cost_usd"] = json!(-0.5);
        let error = parse_session_import(&payload.to_string()).expect_err("negative cost");
        assert!(error.contains("invalid step cost"), "{error}");

        let mut payload = export_json();
        payload["messages"][1]["parts"][1]["name"] = json!("");
        let error = parse_session_import(&payload.to_string()).expect_err("empty tool name");
        assert!(error.contains("empty tool name"), "{error}");

        let mut payload = export_json();
        payload["messages"][1]["parts"][1]["call_id"] = json!("c".repeat(500));
        let error = parse_session_import(&payload.to_string()).expect_err("long call id");
        assert!(error.contains("longer than 200 characters"), "{error}");
    }

    #[test]
    fn pdf_import_rejects_wrong_role_mislabeled_or_invalid_parts_and_excess_count() {
        let mut payload = export_json();
        let data = opencode_core::image::encode_base64(b"%PDF-1.4\nprivate contents\n%%EOF\n");
        let pdf = json!({"type":"document","media_type":"application/pdf","data":data});
        let image_as_pdf =
            json!({"type":"document","media_type":"image/png","data":tiny_png_base64()});
        let mut pdf_as_image = pdf.clone();
        pdf_as_image["type"] = json!("image");
        let mut invalid = pdf.clone();
        invalid["data"] = json!("not-valid-base64!!");
        for (role, parts, reason) in [
            ("assistant", json!([pdf]), "Only user messages"),
            ("system", json!([pdf]), "Only user messages"),
            ("tool", json!([pdf]), "Only user messages"),
            ("user", json!([pdf, image_as_pdf]), "declared part type"),
            ("user", json!([pdf_as_image]), "declared part type"),
            ("user", json!([invalid]), "invalid PDF attachment"),
            ("user", Value::Array(vec![pdf; 9]), "up to 8 files"),
        ] {
            payload["messages"][0]["role"] = json!(role);
            payload["messages"][0]["parts"] = parts;
            let error = parse_session_import(&payload.to_string()).unwrap_err();
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains(&data));
            assert!(!error.contains("not-valid-base64!!"));
        }
    }

    #[test]
    fn invalid_image_parts_are_rejected_and_names_sanitized() {
        let mut payload = export_json();
        payload["messages"][0]["parts"][1]["media_type"] = json!("image/svg+xml");
        let error = parse_session_import(&payload.to_string()).expect_err("bad mime");
        assert!(error.contains("invalid image attachment"), "{error}");

        let mut payload = export_json();
        payload["messages"][0]["parts"][1]["data"] = json!("not-base64!!!");
        let error = parse_session_import(&payload.to_string()).expect_err("bad base64");
        assert!(error.contains("invalid image attachment"), "{error}");

        let mut payload = export_json();
        payload["messages"][0]["parts"][1]["media_type"] = json!("image/jpeg");
        let error = parse_session_import(&payload.to_string()).expect_err("magic mismatch");
        assert!(error.contains("invalid image attachment"), "{error}");

        // Display names are reduced to a sanitized basename; bytes are kept.
        let mut payload = export_json();
        payload["messages"][0]["parts"][1]["name"] = json!("../../escaped/photo.png");
        let parsed = parse_session_import(&payload.to_string()).expect("sanitized name");
        match &parsed.messages[0].parts[1] {
            MessagePart::Image { name, data, .. } => {
                assert_eq!(name.as_deref(), Some("photo.png"));
                assert_eq!(data, &tiny_png_base64());
            }
            other => panic!("unexpected part {other:?}"),
        }

        // Five images on one message exceed the shared attachment cap.
        let mut payload = export_json();
        let image = json!({ "type": "image", "media_type": "image/png", "data": tiny_png_base64(), "name": "x.png" });
        payload["messages"][0]["parts"] =
            json!([image, image.clone(), image.clone(), image.clone(), image]);
        let error = parse_session_import(&payload.to_string()).expect_err("too many images");
        assert!(error.contains("invalid image attachment"), "{error}");
    }

    #[test]
    fn cancelled_calls_round_trip_but_cannot_claim_success_or_carry_artifacts() {
        use serde_json::json;
        let mut payload = export_json();
        let index = 2;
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
    fn tool_result_images_round_trip_through_import_and_are_validated() {
        // Valid tool-result image: preserved verbatim, name sanitized.
        let mut payload = export_json();
        payload["messages"][1]["parts"][2] = json!({
            "type": "tool_result",
            "call_id": "call-1",
            "name": "browser_screenshot",
            "output": "Screenshot of Fixture — 800×600, attached as tool-result image.",
            "is_error": false,
            "truncated": false,
            "images": [{
                "media_type": "image/PNG",
                "data": tiny_png_base64(),
                "name": "../../browser-screenshot.png"
            }]
        });
        let parsed = parse_session_import(&payload.to_string()).expect("valid tool image");
        match &parsed.messages[1].parts[2] {
            MessagePart::ToolResult {
                output,
                images,
                is_error,
                ..
            } => {
                assert_eq!(
                    output,
                    "Screenshot of Fixture — 800×600, attached as tool-result image."
                );
                assert!(!is_error);
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].media_type, "image/png");
                assert_eq!(images[0].data, tiny_png_base64());
                assert_eq!(images[0].name.as_deref(), Some("browser-screenshot.png"));
            }
            other => panic!("unexpected part {other:?}"),
        }

        // Legacy exports without `images` still import unchanged.
        let plain = parse_session_import(&export_json().to_string()).expect("legacy tool result");
        assert!(matches!(
            &plain.messages[1].parts[2],
            MessagePart::ToolResult { images, .. } if images.is_empty()
        ));

        // Invalid MIME / base64 / magic mismatch / count cap are clean errors.
        let cases: Vec<(&str, Value)> = vec![
            (
                "bad mime",
                json!([{ "media_type": "image/svg+xml", "data": tiny_png_base64() }]),
            ),
            (
                "bad base64",
                json!([{ "media_type": "image/png", "data": "not-base64!!!" }]),
            ),
            (
                "magic mismatch",
                json!([{ "media_type": "image/jpeg", "data": tiny_png_base64() }]),
            ),
            (
                "too many",
                json!([
                    { "media_type": "image/png", "data": tiny_png_base64() },
                    { "media_type": "image/png", "data": tiny_png_base64() },
                    { "media_type": "image/png", "data": tiny_png_base64() },
                    { "media_type": "image/png", "data": tiny_png_base64() },
                    { "media_type": "image/png", "data": tiny_png_base64() }
                ]),
            ),
        ];
        for (label, images) in cases {
            let mut payload = export_json();
            payload["messages"][1]["parts"][2]["images"] = images;
            let error = parse_session_import(&payload.to_string()).expect_err(label);
            assert!(
                error.contains("invalid tool-result image"),
                "{label}: {error}"
            );
        }
    }

    #[test]
    fn file_reader_validates_path_extension_size_and_utf8() {
        let lab = tempfile::tempdir().expect("tempdir");
        let root = lab.path();
        let valid = root.join("session.json");
        fs::write(&valid, export_json().to_string()).expect("write valid");
        let text = read_session_import_file(valid.to_str().expect("utf8 path")).expect("read");
        assert!(text.contains("Round trip  session"));

        let upper = root.join("UPPER.JSON");
        fs::write(&upper, "{}").expect("write upper");
        assert_eq!(
            read_session_import_file(upper.to_str().expect("utf8 path")).expect("case-insensitive"),
            "{}"
        );

        // Copy into a non-UTF8 payload.
        let binary = root.join("binary.json");
        fs::write(&binary, [0xff_u8, 0xfe, 0xfd]).expect("write binary");
        assert_eq!(
            read_session_import_file(binary.to_str().expect("utf8 path")).expect_err("utf8"),
            "The session file is not valid UTF-8."
        );

        assert_eq!(
            read_session_import_file("").expect_err("empty"),
            "Choose a session JSON file to import."
        );
        assert_eq!(
            read_session_import_file("relative/session.json").expect_err("relative"),
            "Choose an absolute path to a session JSON file."
        );
        let wrong_ext = root.join("session.txt");
        fs::write(&wrong_ext, "{}").expect("write txt");
        assert_eq!(
            read_session_import_file(wrong_ext.to_str().expect("utf8 path")).expect_err("ext"),
            "Choose a .json session export file to import."
        );
        assert_eq!(
            read_session_import_file(root.to_str().expect("utf8 path")).expect_err("dir"),
            "Choose a .json session export file to import."
        );
        let missing = root.join("missing.json");
        let missing_error =
            read_session_import_file(missing.to_str().expect("utf8 path")).expect_err("missing");
        assert!(
            missing_error.contains("Could not read the session file"),
            "{missing_error}"
        );

        // A sparse oversized file is rejected from metadata without reading it.
        let oversized = root.join("oversized.json");
        let sparse = File::create(&oversized).expect("create sparse");
        sparse
            .set_len(MAX_SESSION_IMPORT_BYTES as u64 + 1)
            .expect("sparse length");
        assert_eq!(
            read_session_import_file(oversized.to_str().expect("utf8 path")).expect_err("size"),
            "The session file is too large to import (32 MiB limit)."
        );
    }
}
