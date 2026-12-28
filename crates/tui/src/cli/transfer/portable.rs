//! Text-only OpenCode session transfers. Use a fresh, inert envelope:
//! a stored provider, workspace, tool call or permission is never an
//! instruction to the importing client.
use super::{
    invalid, valid_import_timestamp, MessagePart, RecordingBuffer, Role, SessionRecord,
    SqliteRepository, TransferError, Uuid, EXPORT_CHANGED, MAX_IMPORT_MESSAGES,
    MAX_SESSION_IMPORT_BYTES, RECORDING_CHOICE,
};
use opencode_storage::repository::SessionExportHistory;
use serde::Serialize;
use serde_json::{json, Value};
use std::io::Write as _;

const LIMIT: &str = "This chat is too large for an OpenCode transfer (10,000 messages or 32 MiB).";
const UNAVAILABLE: &str = "Could not read this chat for an OpenCode transfer.";

#[derive(Serialize)]
struct Transfer {
    info: Value,
    messages: Vec<Value>,
}

fn message(role: Role, id: Uuid, created: i64, text: String) -> Result<Value, TransferError> {
    if !valid_import_timestamp(created) {
        return Err(invalid(UNAVAILABLE));
    }
    let id = format!("msg_{}", id.simple());
    Ok(match role {
        Role::User => json!({"id":id,"type":"user","time":{"created":created},"text":text}),
        Role::Assistant => json!({
            "id":id,"type":"assistant","time":{"created":created,"completed":created},
            "agent":"assistant","model":{"id":"unspecified","providerID":"local"},
            "content":[{"type":"text","text":text}],
        }),
        Role::System | Role::Tool => return Err(invalid(UNAVAILABLE)),
    })
}

// A separately typed, payload-free projection. Don't read a transcript
// first and try to guess what parts should have been removed.
fn redacted(repo: &SqliteRepository, session: &SessionRecord) -> Result<Vec<Value>, TransferError> {
    let rows = repo
        .session_export_shape(session)
        .map_err(|_| invalid(UNAVAILABLE))?
        .ok_or_else(|| invalid(EXPORT_CHANGED))?;
    let mut output = Vec::new();
    for row in rows {
        if !matches!(row.role, Role::User | Role::Assistant) {
            continue;
        }
        if output.len() >= MAX_IMPORT_MESSAGES {
            return Err(invalid(LIMIT));
        }
        let text = if row.kinds.is_empty() {
            "[redacted]".to_owned()
        } else {
            format!("[redacted: {}]", row.kinds.join(", "))
        };
        output.push(message(row.role, Uuid::nil(), output.len() as i64, text)?);
    }
    Ok(output)
}

fn visible(repo: &SqliteRepository, session: &SessionRecord) -> Result<Vec<Value>, TransferError> {
    let rows = match repo
        .session_export_text(session, MAX_SESSION_IMPORT_BYTES)
        .map_err(|_| invalid(UNAVAILABLE))?
    {
        Some(SessionExportHistory::Messages(messages)) => messages,
        Some(SessionExportHistory::NeedsRecordingSave) => return Err(invalid(RECORDING_CHOICE)),
        Some(SessionExportHistory::TooLarge) => return Err(invalid(LIMIT)),
        _ => return Err(invalid(EXPORT_CHANGED)),
    };
    let mut output = Vec::with_capacity(rows.len());
    for row in rows {
        let mut text = String::new();
        for part in row.parts {
            let MessagePart::Text { text: value } = part else {
                return Err(invalid(UNAVAILABLE));
            };
            text.push_str(&value);
        }
        // Background results use synthetic user rows for the runtime.
        // They are tool output, never an instruction for another client.
        if row.role == Role::User && opencode_core::agent::contains_background_result(&text) {
            continue;
        }
        if !text.trim().is_empty() {
            output.push(message(row.role, row.id, row.created_at, text)?);
        }
    }
    Ok(output)
}

pub(in crate::cli) fn opencode_transfer(
    repo: &SqliteRepository,
    session: &SessionRecord,
    sanitize: bool,
) -> Result<(String, usize), TransferError> {
    projection(repo, session, sanitize)?.encode(sanitize)
}

fn projection(
    repo: &SqliteRepository,
    session: &SessionRecord,
    sanitize: bool,
) -> Result<Transfer, TransferError> {
    let messages = if sanitize {
        redacted(repo, session)?
    } else {
        visible(repo, session)?
    };
    let count = messages.len();
    let (id, title, created, updated) = if sanitize {
        (Uuid::nil(), "Redacted conversation", 0, count as i64)
    } else {
        let title = if session.title.trim().is_empty() {
            "Untitled conversation"
        } else {
            session.title.as_str()
        };
        if !valid_import_timestamp(session.created_at)
            || !valid_import_timestamp(session.updated_at)
        {
            return Err(invalid(UNAVAILABLE));
        }
        if title.len() > MAX_SESSION_IMPORT_BYTES {
            return Err(invalid(LIMIT));
        }
        (
            session.id,
            title,
            session.created_at,
            session.updated_at.max(session.created_at),
        )
    };
    let info = json!({
        "id":format!("ses_{}",id.simple()), "title":title, "projectID":"global",
        "cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
        "location":{"directory":"/export"}, "time":{"created":created,"updated":updated}
    });
    Ok(Transfer { info, messages })
}

impl Transfer {
    fn encode(mut self, sanitize: bool) -> Result<(String, usize), TransferError> {
        // Review placeholders must compare equal across the native picker.
        // Only the final wire format receives unrelated, fresh identifiers.
        if sanitize {
            self.info["id"] = json!(format!("ses_{}", Uuid::new_v4().simple()));
            for row in &mut self.messages {
                row["id"] = json!(format!("msg_{}", Uuid::new_v4().simple()));
            }
        }
        let count = self.messages.len();
        let mut bytes = RecordingBuffer::default();
        serde_json::to_writer_pretty(&mut bytes, &self).map_err(|_| invalid(LIMIT))?;
        bytes.write_all(b"\n").map_err(|_| invalid(LIMIT))?;
        let text =
            String::from_utf8(std::mem::take(&mut *bytes.0)).map_err(|_| invalid(UNAVAILABLE))?;
        Ok((text, count))
    }

    fn check_text(&self, runtime: &crate::runtime::Runtime) -> Result<(), &'static str> {
        const PRIVATE:&str = "Could not verify the text is free of credentials and media. Save a redacted copy instead.";
        let safe = crate::runtime::reference_text_check(&runtime.loaded.paths).ok_or(PRIVATE)?;
        let title = self.info["title"].as_str().ok_or(UNAVAILABLE)?;
        let mut raw = zeroize::Zeroizing::new(String::new());
        let mut trimmed = zeroize::Zeroizing::new(String::new());
        let allowed = |v: &str| safe(v) && !v.to_ascii_lowercase().contains(";base64,");
        if !allowed(title) {
            return Err(PRIVATE);
        }
        // All text is bounded before deserialization. Test individual fields
        // and the stream across message boundaries, including continuations.
        for row in &self.messages {
            let text = row
                .get("text")
                .or_else(|| row["content"][0].get("text"))
                .and_then(Value::as_str)
                .ok_or(UNAVAILABLE)?;
            raw.push_str(text);
            trimmed.push_str(text.trim());
        }
        if !allowed(&raw) || (raw != trimmed && !allowed(&trimmed)) {
            return Err(PRIVATE);
        }
        Ok(())
    }
}

/// Produce a text-only OpenCode file for a native chooser. The comparison
/// token covers the exact selected owner and ordered transfer before fresh
/// IDs are assigned. Only this token needs to live across the dialog.
pub fn reviewed_opencode_transfer(
    runtime: &crate::runtime::Runtime,
    session: &SessionRecord,
    sanitize: bool,
) -> Result<(String, blake3::Hash), &'static str> {
    if session.workspace_path != runtime.workspace_key {
        return Err(EXPORT_CHANGED);
    }
    let transfer = projection(&runtime.repository, session, sanitize).map_err(|e| match e {
        TransferError::Invalid(s) if s == RECORDING_CHOICE => {
            "This chat contains recordings. Choose the redacted copy or save full session JSON."
        }
        TransferError::Invalid(s) if s == LIMIT => LIMIT,
        TransferError::Invalid(s) if s == EXPORT_CHANGED => EXPORT_CHANGED,
        _ => UNAVAILABLE,
    })?;
    if !sanitize {
        transfer.check_text(runtime)?;
    }
    let mut hash = blake3::Hasher::new();
    serde_json::to_writer(&mut hash, &(session, sanitize, &transfer)).map_err(|_| UNAVAILABLE)?;
    let (text, _) = transfer.encode(sanitize).map_err(|_| LIMIT)?;
    Ok((text, hash.finalize()))
}
